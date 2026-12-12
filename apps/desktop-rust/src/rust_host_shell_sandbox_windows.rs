//! Canonical Windows WRITE_RESTRICTED tokens, reusable workspace ACEs and private temp grants.

use super::{inside, TempSpec, WorkerSpec};
#[path = "rust_host_shell_conpty_windows.rs"]
mod conpty;
use crate::{
    policy::Preset,
    process::{create_private_directory, ReapResource},
};
use sha2::{Digest, Sha256};
use std::{
    env,
    ffi::{c_void, OsStr, OsString},
    fs::{self, File},
    io,
    mem::{offset_of, size_of},
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        io::{AsRawHandle, FromRawHandle},
    },
    path::{Path, PathBuf},
    ptr::{null, null_mut},
    sync::{Arc, Mutex},
    time::Duration,
};
use windows_sys::Wdk::{
    Foundation::OBJECT_ATTRIBUTES,
    Storage::FileSystem::{
        NtCreateFile, FILE_OPEN, FILE_OPEN_REPARSE_POINT, FILE_SYNCHRONOUS_IO_NONALERT,
    },
};
use windows_sys::Win32::{
    Foundation::{
        CloseHandle, DuplicateHandle, LocalFree, RtlNtStatusToDosError, DUPLICATE_SAME_ACCESS,
        ERROR_NO_MORE_FILES, GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE,
        OBJ_CASE_INSENSITIVE, UNICODE_STRING, WAIT_OBJECT_0, WAIT_TIMEOUT,
    },
    Security::{
        Authorization::{
            ConvertStringSidToSidW, GetNamedSecurityInfoW, GetSecurityInfo, SetEntriesInAclW,
            SetNamedSecurityInfoW, SetSecurityInfo, EXPLICIT_ACCESS_W, GRANT_ACCESS, REVOKE_ACCESS,
            SE_FILE_OBJECT, TRUSTEE_IS_SID, TRUSTEE_IS_UNKNOWN,
        },
        CopySid, CreateRestrictedToken, EqualSid, GetAce, GetLengthSid, GetTokenInformation,
        SetTokenInformation, TokenDefaultDacl, TokenGroups, ACCESS_ALLOWED_ACE, ACE_HEADER, ACL,
        DACL_SECURITY_INFORMATION, DISABLE_MAX_PRIVILEGE, LUA_TOKEN, PSID, SID_AND_ATTRIBUTES,
        SUB_CONTAINERS_AND_OBJECTS_INHERIT, TOKEN_ADJUST_DEFAULT, TOKEN_ASSIGN_PRIMARY,
        TOKEN_DEFAULT_DACL, TOKEN_DUPLICATE, TOKEN_GROUPS, TOKEN_QUERY, WRITE_RESTRICTED,
    },
    Storage::FileSystem::{
        CreateFileW, FileBasicInfo, FileDispositionInfo, FileFullDirectoryInfo,
        FileFullDirectoryRestartInfo, GetFileInformationByHandleEx, GetTempPathW, LockFileEx,
        SetFileInformationByHandle, UnlockFileEx, DELETE, FILE_ALL_ACCESS, FILE_ATTRIBUTE_DEVICE,
        FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_READONLY,
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_BASIC_INFO, FILE_DISPOSITION_INFO,
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_FULL_DIR_INFO,
        FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE,
        FILE_WRITE_ATTRIBUTES, LOCKFILE_EXCLUSIVE_LOCK, OPEN_ALWAYS, OPEN_EXISTING, READ_CONTROL,
        SYNCHRONIZE, WRITE_DAC,
    },
    System::{
        Console::{
            GetStdHandle, SetConsoleCtrlHandler, STD_ERROR_HANDLE, STD_INPUT_HANDLE,
            STD_OUTPUT_HANDLE,
        },
        JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JobObjectBasicAccountingInformation,
            JobObjectExtendedLimitInformation, QueryInformationJobObject, SetInformationJobObject,
            TerminateJobObject, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        },
        Threading::{
            CreateProcessAsUserW, CreateProcessW, DeleteProcThreadAttributeList, GetCurrentProcess,
            GetExitCodeProcess, InitializeProcThreadAttributeList, OpenProcessToken, ResumeThread,
            TerminateProcess, UpdateProcThreadAttribute, WaitForSingleObject, CREATE_SUSPENDED,
            EXTENDED_STARTUPINFO_PRESENT, INFINITE, PROCESS_INFORMATION,
            PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE,
            STARTF_USESHOWWINDOW, STARTF_USESTDHANDLES, STARTUPINFOEXW,
        },
        IO::{IO_STATUS_BLOCK, OVERLAPPED},
    },
};

const GRANT_MASK: u32 = 0x0011_0156;
const LOGON_ID: u32 = 0xc000_0000;

struct Handle(HANDLE);
impl Handle {
    fn new(handle: HANDLE, operation: &str) -> io::Result<Self> {
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            Err(last(operation))
        } else {
            Ok(Self(handle))
        }
    }
}
impl Drop for Handle {
    fn drop(&mut self) {
        // All live process trees have a separate synchronous teardown owner.
        unsafe {
            CloseHandle(self.0);
        }
    }
}

struct Local(*mut c_void);
impl Drop for Local {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                LocalFree(self.0);
            }
        }
    }
}

struct Sid(Local);
impl Sid {
    fn parse(text: &str) -> io::Result<Self> {
        let mut sid = null_mut();
        check("ConvertStringSidToSidW", unsafe {
            ConvertStringSidToSidW(wide(text).as_ptr(), &mut sid)
        })?;
        if sid.is_null() {
            return Err(io::Error::other(
                "ConvertStringSidToSidW returned a null SID",
            ));
        }
        Ok(Self(Local(sid)))
    }
    fn ptr(&self) -> PSID {
        self.0 .0
    }
}

/// The supervisor retains this opened directory until the entire child tree has exited.
struct TempState {
    directory: File,
    path: PathBuf,
    sid: String,
    recorded: bool,
}
impl TempState {
    fn cleanup(&mut self) -> io::Result<()> {
        if self.recorded {
            let sid = Sid::parse(&self.sid)?;
            edit_handle_acl(&self.directory, sid.ptr(), false)?;
            self.recorded = false;
        }
        delete_open_tree(&self.directory)
    }
}

struct TempLease(Mutex<Option<TempState>>);
impl ReapResource for TempLease {
    fn cleanup(&self) -> io::Result<()> {
        let mut state = self
            .0
            .lock()
            .map_err(|_| io::Error::other("shell temp lease lock poisoned"))?;
        if let Some(temp) = state.as_mut() {
            temp.cleanup()?;
        }
        state.take();
        Ok(())
    }
}
impl Drop for TempLease {
    fn drop(&mut self) {
        if let Err(error) = self.cleanup() {
            eprintln!("hydra-shell-sandbox: cleanup: {error}");
        }
    }
}

pub(super) fn prepare(spec: &mut WorkerSpec) -> io::Result<Option<Arc<dyn ReapResource>>> {
    if spec.mode != Preset::WorkspaceWrite {
        return Ok(None);
    }
    let workspace = canonical(&spec.workspace)?;
    let parent = canonical(&native_temp()?)?;
    if inside(&workspace, &parent) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "shell temp root must be outside the workspace",
        ));
    }
    let path = parent.join(format!("hydra-shell-{}", uuid::Uuid::new_v4()));
    create_private_directory(&path)?;
    let directory = match open_private_directory(&path) {
        Ok(directory) => directory,
        Err(error) => {
            let _ = fs::remove_dir(&path);
            return Err(error);
        }
    };
    let path = match canonical(&path) {
        Ok(path) => path,
        Err(error) => {
            let _ = delete_open_tree(&directory);
            return Err(error);
        }
    };
    let sid = sid_text(&path, true)?;
    let lease = Arc::new(TempLease(Mutex::new(Some(TempState {
        directory,
        path,
        sid,
        recorded: false,
    }))));
    let mut state = lease
        .0
        .lock()
        .map_err(|_| io::Error::other("shell temp lease lock poisoned"))?;
    let temp = state.as_mut().expect("allocated temp grant");
    if inside(&workspace, &temp.path) || inside(&temp.path, &workspace) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "private shell temp overlaps its workspace",
        ));
    }
    temp.recorded = true;
    let sid = Sid::parse(&temp.sid)?;
    // Only this lease mutates its random private directory; its mutex serializes edits.
    let outcome = edit_handle_acl(&temp.directory, sid.ptr(), true);
    if outcome.is_ok() {
        spec.temp = Some(TempSpec {
            path: temp.path.clone(),
            sid: temp.sid.clone(),
        });
    }
    drop(state);
    outcome?;
    Ok(Some(lease))
}

pub(super) fn run(spec: &WorkerSpec) -> io::Result<u32> {
    if spec.mode == Preset::DangerFullAccess {
        if spec.pty.is_none() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "unconfined worker requires a terminal",
            ));
        }
        return spawn(None, spec);
    }
    let workspace = canonical(&spec.workspace)?;
    let (workspace_sid, temp_sid) = if spec.mode == Preset::WorkspaceWrite {
        let temp = spec.temp.as_ref().ok_or_else(|| {
            io::Error::other("workspace-write requires its supervisor-owned temp lease")
        })?;
        let path = canonical(&temp.path)?;
        if path != temp.path
            || inside(&workspace, &path)
            || inside(&path, &workspace)
            || temp.sid != sid_text(&path, true)?
        {
            return Err(io::Error::other(
                "invalid supervisor-owned shell temp lease",
            ));
        }
        let sid = derive_sid(&workspace, false)?;
        edit_acl(
            &workspace,
            sid.ptr(),
            true,
            &canonical(&native_temp()?)?.join("hydra-acl-locks"),
        )?;
        let temp_sid = Sid::parse(&temp.sid)?;
        env::set_var("TEMP", &path);
        env::set_var("TMP", &path);
        (Some(sid), Some(temp_sid))
    } else {
        (None, None)
    };
    let token = restricted_token(workspace_sid.as_ref(), temp_sid.as_ref())?;
    check("SetConsoleCtrlHandler", unsafe {
        SetConsoleCtrlHandler(None, 1)
    })?;
    spawn(Some(&token), spec)
}

fn canonical(path: &Path) -> io::Result<PathBuf> {
    let canonical = path.canonicalize()?;
    let text = canonical
        .to_str()
        .ok_or_else(|| io::Error::other("shell sandbox paths must be Unicode"))?;
    // Node realpath.native uses ordinary DOS/UNC spelling; keep its SID derivation stable.
    Ok(if let Some(unc) = text.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{unc}"))
    } else if let Some(dos) = text.strip_prefix(r"\\?\") {
        PathBuf::from(dos)
    } else {
        canonical
    })
}

fn derive_sid(path: &Path, temp: bool) -> io::Result<Sid> {
    Sid::parse(&sid_text(path, temp)?)
}

fn sid_text(path: &Path, temp: bool) -> io::Result<String> {
    let text = path
        .to_str()
        .ok_or_else(|| io::Error::other("shell sandbox paths must be Unicode"))?;
    let digest = Sha256::digest(
        if temp {
            format!("temp\0{text}")
        } else {
            text.into()
        }
        .as_bytes(),
    );
    let sub = |offset| {
        u32::from_le_bytes(digest[offset..offset + 4].try_into().expect("SHA256 field"))
            % ((1 << 30) - 1)
            + 1
    };
    Ok(format!(
        "S-1-4-{}-{}{}",
        sub(0),
        sub(4),
        if temp { "-1" } else { "" }
    ))
}

fn native_temp() -> io::Result<PathBuf> {
    let mut data = vec![0_u16; 32768];
    let length = unsafe { GetTempPathW(data.len() as u32, data.as_mut_ptr()) } as usize;
    if length == 0 {
        return Err(last("GetTempPathW"));
    }
    if length >= data.len() {
        return Err(io::Error::other("Windows temp path is too long"));
    }
    Ok(PathBuf::from(OsString::from_wide(&data[..length])))
}

fn open_private_directory(path: &Path) -> io::Result<File> {
    let handle = Handle::new(
        unsafe {
            CreateFileW(
                wide(path).as_ptr(),
                DELETE
                    | WRITE_DAC
                    | READ_CONTROL
                    | FILE_LIST_DIRECTORY
                    | FILE_READ_ATTRIBUTES
                    | FILE_WRITE_ATTRIBUTES
                    | SYNCHRONIZE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                null(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                null_mut(),
            )
        },
        "CreateFileW(private shell temp)",
    )?;
    let attributes = file_attributes(handle.0)?;
    if attributes
        & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_DEVICE)
        != FILE_ATTRIBUTE_DIRECTORY
    {
        return Err(io::Error::other(
            "private shell temp is not a regular directory",
        ));
    }
    let file = unsafe { File::from_raw_handle(handle.0) };
    std::mem::forget(handle);
    Ok(file)
}

fn file_attributes(handle: HANDLE) -> io::Result<u32> {
    let mut basic = FILE_BASIC_INFO::default();
    check("GetFileInformationByHandleEx(temp attributes)", unsafe {
        GetFileInformationByHandleEx(
            handle,
            FileBasicInfo,
            (&mut basic as *mut FILE_BASIC_INFO).cast(),
            size_of::<FILE_BASIC_INFO>() as u32,
        )
    })?;
    Ok(basic.FileAttributes)
}

fn open_child(parent: &File, name: &OsStr) -> io::Result<File> {
    let mut name_wide: Vec<u16> = name.encode_wide().collect();
    if name_wide.is_empty()
        || name_wide
            .iter()
            .any(|unit| [0, b'/' as u16, b'\\' as u16, b':' as u16].contains(unit))
        || name == "."
        || name == ".."
    {
        return Err(io::Error::other("invalid private temp entry name"));
    }
    let bytes = u16::try_from(name_wide.len() * 2).map_err(io::Error::other)?;
    let mut name = UNICODE_STRING {
        Length: bytes,
        MaximumLength: bytes,
        Buffer: name_wide.as_mut_ptr(),
    };
    let mut attributes = OBJECT_ATTRIBUTES {
        Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: parent.as_raw_handle(),
        ObjectName: &mut name,
        Attributes: OBJ_CASE_INSENSITIVE,
        SecurityDescriptor: null_mut(),
        SecurityQualityOfService: null_mut(),
    };
    let mut handle = null_mut();
    let mut io_status = IO_STATUS_BLOCK::default();
    let code = unsafe {
        NtCreateFile(
            &mut handle,
            DELETE
                | FILE_READ_ATTRIBUTES
                | FILE_WRITE_ATTRIBUTES
                | FILE_LIST_DIRECTORY
                | SYNCHRONIZE,
            &mut attributes,
            &mut io_status,
            null(),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            FILE_OPEN,
            FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT,
            null(),
            0,
        )
    };
    if code < 0 {
        return Err(io::Error::from_raw_os_error(
            unsafe { RtlNtStatusToDosError(code) } as i32,
        ));
    }
    Ok(unsafe { File::from_raw_handle(handle) })
}

fn directory_entries(directory: &File) -> io::Result<Vec<OsString>> {
    let mut entries = Vec::new();
    let mut buffer = [0_u64; 4096];
    let capacity = std::mem::size_of_val(&buffer);
    let mut class = FileFullDirectoryRestartInfo;
    loop {
        if unsafe {
            GetFileInformationByHandleEx(
                directory.as_raw_handle(),
                class,
                buffer.as_mut_ptr().cast(),
                capacity as u32,
            )
        } == 0
        {
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(ERROR_NO_MORE_FILES as i32) {
                return Ok(entries);
            }
            return Err(error);
        }
        class = FileFullDirectoryInfo;
        let pointer = buffer.as_ptr().cast::<u8>();
        let mut offset = 0;
        loop {
            if offset % 8 != 0 || offset + size_of::<FILE_FULL_DIR_INFO>() > capacity {
                return Err(io::Error::other(
                    "invalid private temp directory entry offset",
                ));
            }
            let entry = unsafe { &*pointer.add(offset).cast::<FILE_FULL_DIR_INFO>() };
            let start = offset + offset_of!(FILE_FULL_DIR_INFO, FileName);
            let length = entry.FileNameLength as usize;
            if length % 2 != 0 || start + length > capacity {
                return Err(io::Error::other(
                    "invalid private temp directory entry name",
                ));
            }
            let name = OsString::from_wide(unsafe {
                std::slice::from_raw_parts(pointer.add(start).cast(), length / 2)
            });
            if name != "." && name != ".." {
                entries.push(name);
            }
            if entry.NextEntryOffset == 0 {
                break;
            }
            if (entry.NextEntryOffset as usize) < start + length - offset {
                return Err(io::Error::other(
                    "invalid private temp directory entry length",
                ));
            }
            offset += entry.NextEntryOffset as usize;
        }
    }
}

fn dispose(file: &File) -> io::Result<()> {
    let attributes = file_attributes(file.as_raw_handle())?;
    if attributes & FILE_ATTRIBUTE_READONLY != 0 {
        let attributes = attributes & !FILE_ATTRIBUTE_READONLY;
        let basic = FILE_BASIC_INFO {
            FileAttributes: if attributes == 0 {
                FILE_ATTRIBUTE_NORMAL
            } else {
                attributes
            },
            ..Default::default()
        };
        check(
            "SetFileInformationByHandle(clear readonly temp entry)",
            unsafe {
                SetFileInformationByHandle(
                    file.as_raw_handle(),
                    FileBasicInfo,
                    (&basic as *const FILE_BASIC_INFO).cast(),
                    size_of::<FILE_BASIC_INFO>() as u32,
                )
            },
        )?;
    }
    let disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
    check("SetFileInformationByHandle(delete temp entry)", unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfo,
            (&disposition as *const FILE_DISPOSITION_INFO).cast(),
            size_of::<FILE_DISPOSITION_INFO>() as u32,
        )
    })
}

fn delete_open_tree(root: &File) -> io::Result<()> {
    let directory = root.try_clone()?;
    let entries = directory_entries(&directory)?.into_iter();
    let mut pending = vec![(directory, entries)];
    while let Some((directory, entries)) = pending.last_mut() {
        if let Some(name) = entries.next() {
            let child = open_child(directory, &name)?;
            let attributes = file_attributes(child.as_raw_handle())?;
            if attributes
                & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_DEVICE)
                == FILE_ATTRIBUTE_DIRECTORY
            {
                let entries = directory_entries(&child)?.into_iter();
                pending.push((child, entries));
            } else {
                // The no-follow handle names the link itself, including directory junctions.
                dispose(&child)?;
            }
        } else {
            let (directory, _) = pending.pop().expect("current temp directory");
            dispose(&directory)?;
        }
    }
    Ok(())
}

fn edit_handle_acl(directory: &File, sid: PSID, grant: bool) -> io::Result<()> {
    let mut old = null_mut();
    let mut descriptor = null_mut();
    status("GetSecurityInfo(temp)", unsafe {
        GetSecurityInfo(
            directory.as_raw_handle(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            &mut old,
            null_mut(),
            &mut descriptor,
        )
    })?;
    let _descriptor = Local(descriptor);
    if old.is_null() && !grant {
        return Ok(());
    }
    if grant && !old.is_null() && exact_grant(old, sid)? {
        return Ok(());
    }
    let entry = access(sid, grant, GRANT_MASK, SUB_CONTAINERS_AND_OBJECTS_INHERIT);
    let mut merged = null_mut();
    status("SetEntriesInAclW(temp)", unsafe {
        SetEntriesInAclW(1, &entry, old, &mut merged)
    })?;
    let merged = Local(merged.cast());
    if merged.0.is_null() {
        return Err(io::Error::other("temp ACL merge returned null"));
    }
    status("SetSecurityInfo(temp)", unsafe {
        SetSecurityInfo(
            directory.as_raw_handle(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            merged.0.cast(),
            null(),
        )
    })
}

fn token_data(token: HANDLE, class: i32) -> io::Result<Vec<usize>> {
    let mut length = 0;
    unsafe {
        GetTokenInformation(token, class, null_mut(), 0, &mut length);
    }
    if length == 0 {
        return Err(last("GetTokenInformation(size)"));
    }
    let mut data = vec![0_usize; (length as usize).div_ceil(size_of::<usize>())];
    check("GetTokenInformation", unsafe {
        GetTokenInformation(token, class, data.as_mut_ptr().cast(), length, &mut length)
    })?;
    Ok(data)
}

fn restricted_token(workspace: Option<&Sid>, temp: Option<&Sid>) -> io::Result<Handle> {
    let mut current = null_mut();
    check("OpenProcessToken", unsafe {
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_QUERY | TOKEN_DUPLICATE | TOKEN_ADJUST_DEFAULT | TOKEN_ASSIGN_PRIMARY,
            &mut current,
        )
    })?;
    let current = Handle::new(current, "OpenProcessToken")?;
    let groups = token_data(current.0, TokenGroups)?;
    let header = groups.as_ptr().cast::<TOKEN_GROUPS>();
    let count = unsafe { (*header).GroupCount } as usize;
    let offset = offset_of!(TOKEN_GROUPS, Groups);
    if offset
        + count
            .checked_mul(size_of::<SID_AND_ATTRIBUTES>())
            .ok_or_else(|| io::Error::other("invalid token group count"))?
        > groups.len() * size_of::<usize>()
    {
        return Err(io::Error::other("invalid token group buffer"));
    }
    let entries = unsafe {
        std::slice::from_raw_parts(
            (groups.as_ptr().cast::<u8>().add(offset)).cast::<SID_AND_ATTRIBUTES>(),
            count,
        )
    };
    let source = entries
        .iter()
        .find(|entry| entry.Attributes & LOGON_ID == LOGON_ID)
        .ok_or_else(|| io::Error::other("current token has no logon SID"))?
        .Sid;
    let sid_length = unsafe { GetLengthSid(source) };
    if sid_length == 0 || sid_length > 68 {
        return Err(io::Error::other("invalid logon SID length"));
    }
    let mut logon = vec![0_usize; (sid_length as usize).div_ceil(size_of::<usize>())];
    check("CopySid(logon)", unsafe {
        CopySid(sid_length, logon.as_mut_ptr().cast(), source)
    })?;
    let everyone = Sid::parse("S-1-1-0")?;
    let mut restricting = vec![
        SID_AND_ATTRIBUTES {
            Sid: logon.as_mut_ptr().cast(),
            Attributes: 0,
        },
        SID_AND_ATTRIBUTES {
            Sid: everyone.ptr(),
            Attributes: 0,
        },
    ];
    for sid in [workspace, temp].into_iter().flatten() {
        restricting.push(SID_AND_ATTRIBUTES {
            Sid: sid.ptr(),
            Attributes: 0,
        });
    }
    let mut token = null_mut();
    check("CreateRestrictedToken", unsafe {
        CreateRestrictedToken(
            current.0,
            DISABLE_MAX_PRIVILEGE | LUA_TOKEN | WRITE_RESTRICTED,
            0,
            null(),
            0,
            null(),
            restricting.len() as u32,
            restricting.as_ptr(),
            &mut token,
        )
    })?;
    let token = Handle::new(token, "CreateRestrictedToken")?;
    let data = token_data(token.0, TokenDefaultDacl)?;
    let old = unsafe { (*(data.as_ptr().cast::<TOKEN_DEFAULT_DACL>())).DefaultDacl };
    if old.is_null() {
        return Err(io::Error::other("restricted token has no default DACL"));
    }
    let entry = access(
        temp.or(workspace).unwrap_or(&everyone).ptr(),
        true,
        FILE_ALL_ACCESS,
        0,
    );
    let mut merged = null_mut();
    status("SetEntriesInAclW(token)", unsafe {
        SetEntriesInAclW(1, &entry, old, &mut merged)
    })?;
    let merged = Local(merged.cast());
    if merged.0.is_null() {
        return Err(io::Error::other("token ACL merge returned null"));
    }
    let dacl = TOKEN_DEFAULT_DACL {
        DefaultDacl: merged.0.cast(),
    };
    check("SetTokenInformation(default DACL)", unsafe {
        SetTokenInformation(
            token.0,
            TokenDefaultDacl,
            (&dacl as *const TOKEN_DEFAULT_DACL).cast(),
            size_of::<TOKEN_DEFAULT_DACL>() as u32,
        )
    })?;
    Ok(token)
}

fn access(sid: PSID, grant: bool, mask: u32, inheritance: u32) -> EXPLICIT_ACCESS_W {
    let mut entry = EXPLICIT_ACCESS_W::default();
    entry.grfAccessPermissions = if grant { mask } else { 0 };
    entry.grfAccessMode = if grant { GRANT_ACCESS } else { REVOKE_ACCESS };
    entry.grfInheritance = inheritance;
    entry.Trustee.TrusteeForm = TRUSTEE_IS_SID;
    entry.Trustee.TrusteeType = TRUSTEE_IS_UNKNOWN;
    entry.Trustee.ptstrName = sid.cast();
    entry
}

fn edit_acl(path: &Path, sid: PSID, grant: bool, lock_root: &Path) -> io::Result<()> {
    with_acl_lock(path, lock_root, || edit_acl_locked(path, sid, grant))
}

fn with_acl_lock(
    path: &Path,
    lock_root: &Path,
    action: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    let digest = Sha256::digest(
        path.to_str()
            .ok_or_else(|| io::Error::other("non-Unicode ACL path"))?
            .to_lowercase()
            .as_bytes(),
    );
    let hex = digest[..8]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    fs::create_dir_all(lock_root)?;
    let lock_path = wide(lock_root.join(format!("{hex}.lock")));
    let handle = Handle::new(
        unsafe {
            CreateFileW(
                lock_path.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                null(),
                OPEN_ALWAYS,
                0,
                null_mut(),
            )
        },
        "CreateFileW(ACL lock)",
    )?;
    let mut overlapped = OVERLAPPED::default();
    check("LockFileEx(ACL)", unsafe {
        LockFileEx(handle.0, LOCKFILE_EXCLUSIVE_LOCK, 0, 1, 0, &mut overlapped)
    })?;
    let outcome = action();
    let unlock = check("UnlockFileEx(ACL)", unsafe {
        UnlockFileEx(handle.0, 0, 1, 0, &mut overlapped)
    });
    outcome.and(unlock)
}

fn edit_acl_locked(path: &Path, sid: PSID, grant: bool) -> io::Result<()> {
    let path_wide = wide(path);
    let mut old = null_mut();
    let mut descriptor = null_mut();
    status("GetNamedSecurityInfoW", unsafe {
        GetNamedSecurityInfoW(
            path_wide.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            &mut old,
            null_mut(),
            &mut descriptor,
        )
    })?;
    let descriptor = Local(descriptor);
    if old.is_null() && !grant {
        return Ok(());
    }
    if grant && !old.is_null() && exact_grant(old, sid)? {
        return Ok(());
    }
    let entry = access(sid, grant, GRANT_MASK, SUB_CONTAINERS_AND_OBJECTS_INHERIT);
    let mut merged = null_mut();
    status("SetEntriesInAclW(directory)", unsafe {
        SetEntriesInAclW(1, &entry, old, &mut merged)
    })?;
    let merged = Local(merged.cast());
    if merged.0.is_null() {
        return Err(io::Error::other("directory ACL merge returned null"));
    }
    drop(descriptor);
    status("SetNamedSecurityInfoW", unsafe {
        SetNamedSecurityInfoW(
            path_wide.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            merged.0.cast(),
            null(),
        )
    })
    .map_err(|error| io::Error::other(format!("{}: {error}", path.display())))
}

fn exact_grant(acl: *mut ACL, sid: PSID) -> io::Result<bool> {
    let count = unsafe { (*acl).AceCount };
    for index in 0..count {
        let mut ace = null_mut();
        check("GetAce", unsafe { GetAce(acl, index as u32, &mut ace) })?;
        let header = unsafe { &*ace.cast::<ACE_HEADER>() };
        if header.AceType != 0
            || header.AceFlags != SUB_CONTAINERS_AND_OBJECTS_INHERIT as u8
            || (header.AceSize as usize) < offset_of!(ACCESS_ALLOWED_ACE, SidStart) + 8
        {
            continue;
        }
        let entry = unsafe { &*ace.cast::<ACCESS_ALLOWED_ACE>() };
        let embedded = (&entry.SidStart as *const u32).cast_mut().cast::<c_void>();
        let sid_bytes = unsafe { GetLengthSid(embedded) } as usize;
        if sid_bytes < 8
            || offset_of!(ACCESS_ALLOWED_ACE, SidStart) + sid_bytes > header.AceSize as usize
        {
            return Err(io::Error::other("invalid SID in directory ACL"));
        }
        if entry.Mask == GRANT_MASK && unsafe { EqualSid(embedded, sid) } != 0 {
            return Ok(true);
        }
    }
    Ok(false)
}

struct Attributes(Vec<usize>, Vec<HANDLE>);
impl Attributes {
    fn new() -> io::Result<Self> {
        let mut bytes = 0;
        unsafe {
            InitializeProcThreadAttributeList(null_mut(), 1, 0, &mut bytes);
        }
        if bytes == 0 {
            return Err(last("InitializeProcThreadAttributeList(size)"));
        }
        let mut words = vec![0_usize; bytes.div_ceil(size_of::<usize>())];
        check("InitializeProcThreadAttributeList", unsafe {
            InitializeProcThreadAttributeList(words.as_mut_ptr().cast(), 1, 0, &mut bytes)
        })?;
        Ok(Self(words, Vec::new()))
    }
    fn handles(handles: &[HANDLE]) -> io::Result<Self> {
        let mut list = Self::new()?;
        // Win32 retains the value buffer until this attribute list is deleted.
        list.1 = handles.to_vec();
        check("UpdateProcThreadAttribute(handles)", unsafe {
            UpdateProcThreadAttribute(
                list.0.as_mut_ptr().cast(),
                0,
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                list.1.as_ptr().cast(),
                std::mem::size_of_val(list.1.as_slice()),
                null_mut(),
                null(),
            )
        })?;
        Ok(list)
    }
    fn console(console: windows_sys::Win32::System::Console::HPCON) -> io::Result<Self> {
        let mut list = Self::new()?;
        check("UpdateProcThreadAttribute(pseudoconsole)", unsafe {
            UpdateProcThreadAttribute(
                list.0.as_mut_ptr().cast(),
                0,
                PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
                console as *const c_void,
                size_of::<windows_sys::Win32::System::Console::HPCON>(),
                null_mut(),
                null(),
            )
        })?;
        Ok(list)
    }
}
impl Drop for Attributes {
    fn drop(&mut self) {
        unsafe {
            DeleteProcThreadAttributeList(self.0.as_mut_ptr().cast());
        }
    }
}

struct Job(Handle);
impl Job {
    fn stop(&self) -> io::Result<()> {
        check("TerminateJobObject", unsafe {
            TerminateJobObject(self.0 .0, 1)
        })?;
        loop {
            let mut accounting = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
            check("QueryInformationJobObject", unsafe {
                QueryInformationJobObject(
                    self.0 .0,
                    JobObjectBasicAccountingInformation,
                    (&mut accounting as *mut JOBOBJECT_BASIC_ACCOUNTING_INFORMATION).cast(),
                    size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
                    null_mut(),
                )
            })?;
            if accounting.ActiveProcesses == 0 {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}
impl Drop for Job {
    fn drop(&mut self) {
        if let Err(error) = self.stop() {
            eprintln!("hydra-shell-sandbox: process-tree cleanup: {error}");
        }
    }
}

fn spawn(token: Option<&Handle>, spec: &WorkerSpec) -> io::Result<u32> {
    // Reverse drop order stops the Job before terminal teardown on every failed launch.
    let mut terminal = spec.pty.as_ref().map(conpty::Terminal::new).transpose()?;
    let job = Job(Handle::new(
        unsafe { CreateJobObjectW(null(), null()) },
        "CreateJobObjectW",
    )?);
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    check("SetInformationJobObject", unsafe {
        SetInformationJobObject(
            job.0 .0,
            JobObjectExtendedLimitInformation,
            (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
    })?;
    let stdio = if terminal.is_none() {
        Some((
            duplicate(STD_INPUT_HANDLE)?,
            duplicate(STD_OUTPUT_HANDLE)?,
            duplicate(STD_ERROR_HANDLE)?,
        ))
    } else {
        None
    };
    let mut attributes = if let Some(terminal) = &terminal {
        Attributes::console(terminal.handle())?
    } else {
        let (stdin, stdout, stderr) = stdio.as_ref().expect("pipe stdio");
        Attributes::handles(&[stdin.0, stdout.0, stderr.0])?
    };
    let mut startup = STARTUPINFOEXW::default();
    startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
    startup.StartupInfo.dwFlags = STARTF_USESHOWWINDOW | STARTF_USESTDHANDLES;
    startup.StartupInfo.wShowWindow = 0;
    if let Some((stdin, stdout, stderr)) = &stdio {
        startup.StartupInfo.hStdInput = stdin.0;
        startup.StartupInfo.hStdOutput = stdout.0;
        startup.StartupInfo.hStdError = stderr.0;
    } else {
        // Explicit invalid handles prevent inheriting the worker's redirected pipes into ConPTY.
        startup.StartupInfo.hStdInput = INVALID_HANDLE_VALUE;
        startup.StartupInfo.hStdOutput = INVALID_HANDLE_VALUE;
        startup.StartupInfo.hStdError = INVALID_HANDLE_VALUE;
    }
    startup.lpAttributeList = attributes.0.as_mut_ptr().cast();
    let program = wide(&spec.program);
    let mut argv = vec![quote(
        spec.program.to_str().expect("validated Unicode executable"),
    )];
    argv.extend(spec.args.iter().map(|arg| quote(arg)));
    let mut command = wide(argv.join(" "));
    if command.len() > 32767 {
        return Err(io::Error::other("confined shell command is too long"));
    }
    let cwd = wide(if terminal.is_some() {
        canonical(&spec.cwd)?
    } else {
        spec.cwd.clone()
    });
    let mut info = PROCESS_INFORMATION::default();
    let inherit = i32::from(terminal.is_none());
    let created = if let Some(token) = token {
        unsafe {
            CreateProcessAsUserW(
                token.0,
                program.as_ptr(),
                command.as_mut_ptr(),
                null(),
                null(),
                inherit,
                CREATE_SUSPENDED | EXTENDED_STARTUPINFO_PRESENT,
                null(),
                cwd.as_ptr(),
                &startup.StartupInfo,
                &mut info,
            )
        }
    } else {
        unsafe {
            CreateProcessW(
                program.as_ptr(),
                command.as_mut_ptr(),
                null(),
                null(),
                inherit,
                CREATE_SUSPENDED | EXTENDED_STARTUPINFO_PRESENT,
                null(),
                cwd.as_ptr(),
                &startup.StartupInfo,
                &mut info,
            )
        }
    };
    check("CreateProcess(shell)", created)?;
    let process = Handle::new(info.hProcess, "CreateProcessAsUserW(process)")?;
    let thread = Handle::new(info.hThread, "CreateProcessAsUserW(thread)")?;
    if let Some(terminal) = &mut terminal {
        terminal.connected();
    }
    if let Err(error) = check("AssignProcessToJobObject", unsafe {
        AssignProcessToJobObject(job.0 .0, process.0)
    }) {
        check("TerminateProcess(unassigned)", unsafe {
            TerminateProcess(process.0, 127)
        })?;
        unsafe {
            WaitForSingleObject(process.0, INFINITE);
        }
        return Err(error);
    }
    if unsafe { ResumeThread(thread.0) } == u32::MAX {
        return Err(last("ResumeThread"));
    }
    drop(thread);
    if let Some(terminal) = &terminal {
        loop {
            match unsafe { WaitForSingleObject(process.0, 25) } {
                WAIT_OBJECT_0 => break,
                WAIT_TIMEOUT => {
                    if let Some(error) = terminal.failure() {
                        return Err(io::Error::other(format!("terminal relay: {error}")));
                    }
                }
                _ => return Err(last("WaitForSingleObject(terminal shell)")),
            }
        }
    } else if unsafe { WaitForSingleObject(process.0, INFINITE) } != WAIT_OBJECT_0 {
        return Err(last("WaitForSingleObject(shell)"));
    }
    let mut code = 0;
    check("GetExitCodeProcess", unsafe {
        GetExitCodeProcess(process.0, &mut code)
    })?;
    job.stop()?;
    if let Some(terminal) = &mut terminal {
        terminal.finish()?;
    }
    Ok(code)
}

fn duplicate(kind: u32) -> io::Result<Handle> {
    let mut handle = null_mut();
    check("DuplicateHandle(stdio)", unsafe {
        DuplicateHandle(
            GetCurrentProcess(),
            GetStdHandle(kind),
            GetCurrentProcess(),
            &mut handle,
            0,
            1,
            DUPLICATE_SAME_ACCESS,
        )
    })?;
    Handle::new(handle, "DuplicateHandle(stdio)")
}

fn quote(value: &str) -> String {
    let mut result = String::from("\"");
    let mut slashes = 0;
    for character in value.chars() {
        if character == '\\' {
            slashes += 1;
            continue;
        }
        result.extend(std::iter::repeat_n(
            '\\',
            if character == '"' {
                slashes * 2 + 1
            } else {
                slashes
            },
        ));
        result.push(character);
        slashes = 0;
    }
    result.extend(std::iter::repeat_n('\\', slashes * 2));
    result.push('"');
    result
}

fn wide(value: impl AsRef<OsStr>) -> Vec<u16> {
    value.as_ref().encode_wide().chain(Some(0)).collect()
}
fn last(operation: &str) -> io::Error {
    io::Error::other(format!("{operation}: {}", io::Error::last_os_error()))
}
fn check(operation: &str, result: i32) -> io::Result<()> {
    if result == 0 {
        Err(last(operation))
    } else {
        Ok(())
    }
}
fn status(operation: &str, code: u32) -> io::Result<()> {
    if code == 0 {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "{operation}: {}",
            io::Error::from_raw_os_error(code as i32)
        )))
    }
}
