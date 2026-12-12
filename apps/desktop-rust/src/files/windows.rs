//! Windows file operations relative to open directory handles.

use super::{denied, invalid, RelocatedVersion};
use cap_std::{
    ambient_authority,
    fs::{Dir, File, Metadata},
};
use std::{
    ffi::{OsStr, OsString},
    fs,
    io::{self, Write},
    mem::{offset_of, size_of},
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        io::{AsRawHandle, FromRawHandle},
    },
    path::{Component, Path, PathBuf, Prefix},
    ptr::{null, null_mut},
};
use windows_sys::{
    Wdk::{
        Foundation::OBJECT_ATTRIBUTES,
        Storage::FileSystem::{
            FileRenameInformation, NtCreateFile, NtSetInformationFile, FILE_CREATE,
            FILE_DIRECTORY_FILE, FILE_NON_DIRECTORY_FILE, FILE_OPEN, FILE_OPEN_REPARSE_POINT,
            FILE_RENAME_INFORMATION, FILE_SYNCHRONOUS_IO_NONALERT,
        },
    },
    Win32::{
        Foundation::{
            LocalFree, RtlNtStatusToDosError, ERROR_NO_MORE_FILES, GENERIC_READ, GENERIC_WRITE,
            OBJ_CASE_INSENSITIVE, UNICODE_STRING,
        },
        Security::{
            Authorization::{GetSecurityInfo, SetSecurityInfo, SE_FILE_OBJECT},
            GetSecurityDescriptorControl, DACL_SECURITY_INFORMATION,
            PROTECTED_DACL_SECURITY_INFORMATION, SE_DACL_PROTECTED,
            UNPROTECTED_DACL_SECURITY_INFORMATION,
        },
        Storage::FileSystem::{
            FileBasicInfo, FileDispositionInfoEx, FileFullDirectoryInfo,
            FileFullDirectoryRestartInfo, FileIdInfo, FileStandardInfo, GetFileInformationByHandleEx,
            SetFileInformationByHandle, DELETE, FILE_ATTRIBUTE_DEVICE, FILE_ATTRIBUTE_DIRECTORY,
            FILE_ATTRIBUTE_REPARSE_POINT, FILE_BASIC_INFO, FILE_DISPOSITION_INFO_EX, FILE_STANDARD_INFO,
            FILE_DISPOSITION_FLAG_DELETE, FILE_DISPOSITION_FLAG_POSIX_SEMANTICS,
            FILE_FULL_DIR_INFO, FILE_ID_INFO, FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES,
            FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, SYNCHRONIZE, WRITE_DAC,
        },
        System::IO::IO_STATUS_BLOCK,
    },
};

const NONREGULAR: u32 = FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_DEVICE;
const SHARE: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;

pub(super) fn valid_name(name: &str) -> bool {
    if name.ends_with(['.', ' ']) || name.chars().any(|ch| ch < ' ') {
        return false;
    }
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    !matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) && !stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
        .is_some_and(|digit| {
            matches!(
                digit,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
}

pub(super) fn split_root(path: &Path) -> io::Result<(PathBuf, &Path)> {
    let mut parts = path.components();
    let Some(Component::Prefix(prefix)) = parts.next() else {
        return Err(invalid("workspace path is invalid"));
    };
    if !matches!(
        prefix.kind(),
        Prefix::Disk(_) | Prefix::VerbatimDisk(_) | Prefix::UNC(..) | Prefix::VerbatimUNC(..)
    ) || parts.next() != Some(Component::RootDir)
    {
        return Err(invalid("workspace path is invalid"));
    }
    let mut volume = PathBuf::from(prefix.as_os_str());
    volume.push(r"\");
    Ok((volume, parts.as_path()))
}

pub(super) fn open_volume(volume: &Path) -> io::Result<Dir> {
    let dir = Dir::open_ambient_dir(volume, ambient_authority())?;
    let attrs = basic(&dir)?.FileAttributes;
    if attrs & NONREGULAR != 0 || attrs & FILE_ATTRIBUTE_DIRECTORY == 0 {
        return Err(denied("workspace volume is not a regular directory"));
    }
    Ok(dir)
}

pub(super) fn open_entry(
    parent: &impl AsRawHandle,
    name: &OsStr,
    access: u32,
    share: u32,
    disposition: u32,
    options: u32,
) -> io::Result<fs::File> {
    let name = name
        .to_str()
        .ok_or_else(|| invalid("file name is not UTF-8"))?;
    super::validate_name(name)?;
    let mut wide: Vec<_> = name.encode_utf16().collect();
    let bytes = u16::try_from(wide.len() * 2).map_err(|_| invalid("file name is too long"))?;
    let mut name = UNICODE_STRING {
        Length: bytes,
        MaximumLength: bytes,
        Buffer: wide.as_mut_ptr(),
    };
    let mut attributes = OBJECT_ATTRIBUTES {
        Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: parent.as_raw_handle(),
        ObjectName: &mut name,
        Attributes: OBJ_CASE_INSENSITIVE,
        SecurityDescriptor: null_mut(),
        SecurityQualityOfService: null_mut(),
    };
    let mut result = null_mut();
    let mut io_status = IO_STATUS_BLOCK::default();
    // The buffers and parent handle stay live for this synchronous call with a single name.
    let status = unsafe {
        NtCreateFile(
            &mut result,
            access | SYNCHRONIZE,
            &mut attributes,
            &mut io_status,
            null(),
            0,
            share,
            disposition,
            options | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT,
            null(),
            0,
        )
    };
    if status < 0 {
        return Err(io::Error::from_raw_os_error(
            unsafe { RtlNtStatusToDosError(status) } as i32,
        ));
    }
    // NtCreateFile transferred ownership of the returned handle.
    Ok(unsafe { fs::File::from_raw_handle(result) })
}

pub(super) fn open_dir(parent: &Dir, name: &OsStr) -> io::Result<Dir> {
    let file = open_entry(
        parent,
        name,
        FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES,
        SHARE,
        FILE_OPEN,
        FILE_DIRECTORY_FILE,
    )?;
    regular(&file)?;
    Ok(Dir::from_std_file(file))
}

pub(super) fn read_file(parent: &Dir, name: &OsStr) -> io::Result<File> {
    let file = open_entry(
        parent,
        name,
        GENERIC_READ,
        SHARE,
        FILE_OPEN,
        FILE_NON_DIRECTORY_FILE,
    )?;
    regular(&file)?;
    Ok(File::from_std(file))
}

pub(super) fn entry_metadata(parent: &Dir, name: &OsStr) -> io::Result<Metadata> {
    let file = open_entry(parent, name, FILE_READ_ATTRIBUTES, SHARE, FILE_OPEN, 0)?;
    regular(&file)?;
    File::from_std(file).metadata()
}

pub(super) fn create(parent: &Dir, name: &OsStr, directory: bool) -> io::Result<()> {
    let options = if directory {
        FILE_DIRECTORY_FILE
    } else {
        FILE_NON_DIRECTORY_FILE
    };
    open_entry(
        parent,
        name,
        FILE_READ_ATTRIBUTES,
        SHARE,
        FILE_CREATE,
        options,
    )?;
    Ok(())
}

fn basic(file: &impl AsRawHandle) -> io::Result<FILE_BASIC_INFO> {
    let mut data = FILE_BASIC_INFO::default();
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileBasicInfo,
            (&mut data as *mut FILE_BASIC_INFO).cast(),
            size_of::<FILE_BASIC_INFO>() as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(data)
}

pub(super) fn regular(file: &impl AsRawHandle) -> io::Result<FILE_BASIC_INFO> {
    let data = basic(file)?;
    if data.FileAttributes & NONREGULAR != 0 {
        return Err(denied("path is not a regular file or directory"));
    }
    Ok(data)
}

struct Stamp {
    identity: (u64, u128, u64, i64),
    changed: i64,
}

impl Stamp {
    fn version(&self) -> String {
        let (volume, file, size, modified) = self.identity;
        format!("{volume}:{file}:{size}:{modified}:{}", self.changed)
    }
}

fn stamp(file: &impl AsRawHandle, size: u64) -> io::Result<Stamp> {
    let data = regular(file)?;
    let mut id = FILE_ID_INFO::default();
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileIdInfo,
            (&mut id as *mut FILE_ID_INFO).cast(),
            size_of::<FILE_ID_INFO>() as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(Stamp {
        identity: (
            id.VolumeSerialNumber,
            u128::from_le_bytes(id.FileId.Identifier),
            size,
            data.LastWriteTime,
        ),
        changed: data.ChangeTime,
    })
}

pub(super) fn version(file: &File, metadata: &Metadata) -> io::Result<String> {
    Ok(stamp(file, metadata.len())?.version())
}

fn rename(file: &impl AsRawHandle, parent: &Dir, name: &OsStr, replace: bool) -> io::Result<()> {
    let wide: Vec<_> = name.encode_wide().collect();
    let name_bytes = wide.len() * size_of::<u16>();
    let offset = offset_of!(FILE_RENAME_INFORMATION, FileName);
    let length = (offset + name_bytes).max(size_of::<FILE_RENAME_INFORMATION>());
    let mut buffer = vec![0_usize; length.div_ceil(size_of::<usize>())];
    // The native structure ends in a variable-length UTF-16 name.
    let info = buffer.as_mut_ptr().cast::<FILE_RENAME_INFORMATION>();
    let mut io_status = IO_STATUS_BLOCK::default();
    let status = unsafe {
        (*info).Anonymous.ReplaceIfExists = replace;
        (*info).RootDirectory = parent.as_raw_handle();
        (*info).FileNameLength = name_bytes as u32;
        let name = buffer.as_mut_ptr().cast::<u8>().add(offset).cast::<u16>();
        name.copy_from_nonoverlapping(wide.as_ptr(), wide.len());
        NtSetInformationFile(
            file.as_raw_handle(),
            &mut io_status,
            info.cast(),
            length as u32,
            FileRenameInformation,
        )
    };
    if status < 0 {
        return Err(io::Error::from_raw_os_error(
            unsafe { RtlNtStatusToDosError(status) } as i32,
        ));
    }
    Ok(())
}

pub(super) fn relocate(
    from: &Dir,
    source: &OsStr,
    to: &Dir,
    dest: &OsStr,
) -> io::Result<(bool, Option<RelocatedVersion>)> {
    let file = open_entry(
        from,
        source,
        DELETE | FILE_READ_ATTRIBUTES,
        SHARE,
        FILE_OPEN,
        0,
    )?;
    let directory = regular(&file)?.FileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0;
    let before = if directory {
        None
    } else {
        Some(stamp(&file, file.metadata()?.len())?)
    };
    rename(&file, to, dest, false)?;
    let version = if let Some(before) = before {
        let after = stamp(&file, file.metadata()?.len())?;
        (before.identity == after.identity).then(|| RelocatedVersion {
            before: before.version(),
            after: after.version(),
        })
    } else {
        None
    };
    Ok((directory, version))
}

pub(super) fn links(file: &File) -> io::Result<u32> {
    let mut data = FILE_STANDARD_INFO::default();
    // The typed output buffer is live for this synchronous query.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileStandardInfo,
            (&mut data as *mut FILE_STANDARD_INFO).cast(),
            size_of::<FILE_STANDARD_INFO>() as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(data.NumberOfLinks)
}

fn open_expected(parent: &Dir, name: &OsStr, expected: &str, confined: bool) -> io::Result<File> {
    let current = read_file(parent, name)?;
    if confined && links(&current)? != 1 {
        return Err(denied("workspace tools require a file with one link"));
    }
    if version(&current, &current.metadata()?)? != expected {
        return Err(io::Error::other("file changed since it was opened"));
    }
    Ok(current)
}

pub(super) fn write_text(parent: &Dir, name: &OsStr, bytes: &[u8], expected: Option<&str>, confined: bool) -> io::Result<()> {
    let current = expected.map(|version| open_expected(parent, name, version, confined)).transpose()?;
    let temporary_name = format!(".hydra-save-{}", uuid::Uuid::new_v4());
    let mut temporary = open_entry(
        parent,
        OsStr::new(&temporary_name),
        GENERIC_WRITE | DELETE | WRITE_DAC,
        0,
        FILE_CREATE,
        FILE_NON_DIRECTORY_FILE,
    )?;
    let result = (|| {
        if let Some(current) = current {
            copy_access_list(&current, &temporary)?;
        }
        temporary.write_all(bytes)?;
        temporary.sync_all()?;
        if let Some(expected) = expected {
            open_expected(parent, name, expected, confined)?;
        }
        rename(&temporary, parent, name, expected.is_some())
    })();
    if result.is_err() {
        let _ = dispose(&temporary);
    }
    result
}

#[cfg(feature = "rust-host")]
pub(super) fn delete_versioned(parent: &Dir, name: &OsStr, expected: &str) -> io::Result<()> {
    let file = open_entry(parent, name, DELETE | GENERIC_READ, SHARE, FILE_OPEN, FILE_NON_DIRECTORY_FILE)?;
    regular(&file)?;
    let file = File::from_std(file);
    if links(&file)? != 1 || version(&file, &file.metadata()?)? != expected {
        return Err(io::Error::other("file changed since it was opened"));
    }
    dispose(&file)
}

fn copy_access_list(source: &File, target: &fs::File) -> io::Result<()> {
    let mut descriptor = null_mut();
    let mut acl = null_mut();
    // The returned ACL belongs to the descriptor until LocalFree.
    let status = unsafe {
        GetSecurityInfo(
            source.as_raw_handle(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            &mut acl,
            null_mut(),
            &mut descriptor,
        )
    };
    if status != 0 {
        return Err(io::Error::from_raw_os_error(status as i32));
    }
    let result = {
        let mut control = 0;
        let mut revision = 0;
        if unsafe { GetSecurityDescriptorControl(descriptor, &mut control, &mut revision) } == 0 {
            Err(io::Error::last_os_error())
        } else {
            let inheritance = if control & SE_DACL_PROTECTED != 0 {
                PROTECTED_DACL_SECURITY_INFORMATION
            } else {
                UNPROTECTED_DACL_SECURITY_INFORMATION
            };
            let status = unsafe {
                SetSecurityInfo(
                    target.as_raw_handle(),
                    SE_FILE_OBJECT,
                    DACL_SECURITY_INFORMATION | inheritance,
                    null_mut(),
                    null_mut(),
                    acl,
                    null(),
                )
            };
            if status == 0 {
                Ok(())
            } else {
                Err(io::Error::from_raw_os_error(status as i32))
            }
        }
    };
    unsafe { LocalFree(descriptor.cast()) };
    result
}

fn directory_entries(dir: &impl AsRawHandle) -> io::Result<Vec<(OsString, u32)>> {
    let mut entries = Vec::new();
    let mut buffer = [0_u64; 4096];
    let length = size_of::<[u64; 4096]>();
    let mut class = FileFullDirectoryRestartInfo;
    loop {
        let pointer = buffer.as_mut_ptr().cast::<u8>();
        let ok = unsafe {
            GetFileInformationByHandleEx(dir.as_raw_handle(), class, pointer.cast(), length as u32)
        };
        if ok == 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(ERROR_NO_MORE_FILES as i32) {
                return Ok(entries);
            }
            return Err(error);
        }
        class = FileFullDirectoryInfo;
        let mut offset = 0;
        loop {
            let name_offset = offset + offset_of!(FILE_FULL_DIR_INFO, FileName);
            if offset + size_of::<FILE_FULL_DIR_INFO>() > length || offset % 8 != 0 {
                return Err(io::Error::other("invalid directory entry offset"));
            }
            // The aligned kernel entry contains an inline UTF-16 name after its integer fields.
            let item = unsafe { &*pointer.add(offset).cast::<FILE_FULL_DIR_INFO>() };
            let bytes = item.FileNameLength as usize;
            if bytes % 2 != 0 || name_offset + bytes > length {
                return Err(io::Error::other("invalid directory entry name"));
            }
            let name = unsafe {
                std::slice::from_raw_parts(pointer.add(name_offset).cast::<u16>(), bytes / 2)
            };
            let name = OsString::from_wide(name);
            if name != "." && name != ".." {
                entries.push((name, item.FileAttributes));
            }
            if item.NextEntryOffset == 0 {
                break;
            }
            if (item.NextEntryOffset as usize) < name_offset + bytes - offset {
                return Err(io::Error::other("invalid directory entry length"));
            }
            offset += item.NextEntryOffset as usize;
        }
    }
}

pub(super) fn children(dir: &Dir) -> io::Result<Vec<(OsString, bool)>> {
    Ok(directory_entries(dir)?
        .into_iter()
        .filter_map(|(name, attributes)| {
            (attributes & NONREGULAR == 0
                && name
                    .to_str()
                    .is_some_and(|text| super::validate_name(text).is_ok()))
            .then_some((name, attributes & FILE_ATTRIBUTE_DIRECTORY != 0))
        })
        .collect())
}

fn dispose(file: &impl AsRawHandle) -> io::Result<()> {
    let info = FILE_DISPOSITION_INFO_EX {
        Flags: FILE_DISPOSITION_FLAG_DELETE | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS,
    };
    let ok = unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfoEx,
            (&info as *const FILE_DISPOSITION_INFO_EX).cast(),
            size_of::<FILE_DISPOSITION_INFO_EX>() as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub(super) fn delete(parent: &Dir, name: &OsStr) -> io::Result<()> {
    let access = DELETE | FILE_READ_ATTRIBUTES | FILE_LIST_DIRECTORY;
    let file = open_entry(parent, name, access, SHARE, FILE_OPEN, 0)?;
    if regular(&file)?.FileAttributes & FILE_ATTRIBUTE_DIRECTORY == 0 {
        return dispose(&file);
    }
    let children = directory_entries(&file)?.into_iter();
    let mut pending = vec![(file, children)];
    while let Some((directory, entries)) = pending.last_mut() {
        if let Some((child, _)) = entries.next() {
            let file = open_entry(directory, &child, access, SHARE, FILE_OPEN, 0)?;
            let attrs = basic(&file)?.FileAttributes;
            if attrs & (NONREGULAR | FILE_ATTRIBUTE_DIRECTORY) == FILE_ATTRIBUTE_DIRECTORY {
                let children = directory_entries(&file)?.into_iter();
                pending.push((file, children));
            } else {
                // Dispose the reparse point itself and never enumerate its target.
                dispose(&file)?;
            }
        } else {
            let (completed, _) = pending.pop().expect("current directory");
            dispose(&completed)?;
        }
    }
    Ok(())
}
