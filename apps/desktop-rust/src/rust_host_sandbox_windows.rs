//! Windows LPAC creation, exact stdio inheritance, and kill-on-close process limits.

use super::{Spec, WindowsCapability};
use hydra_desktop_rust::files::{PluginTree, WorkspaceFiles};
use sha2::{Digest, Sha256};
use std::{
    env, io,
    mem::size_of,
    os::windows::ffi::OsStrExt,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::{
        CloseHandle, DuplicateHandle, LocalFree, DUPLICATE_SAME_ACCESS, HANDLE,
        INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
    },
    Security::{
        Authorization::ConvertSidToStringSidW,
        DeriveCapabilitySidsFromName, FreeSid,
        Isolation::{
            CreateAppContainerProfile, DeleteAppContainerProfile,
            DeriveAppContainerSidFromAppContainerName,
        },
        SECURITY_CAPABILITIES, SID_AND_ATTRIBUTES,
    },
    System::{
        Console::{GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE},
        JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
            SetInformationJobObject, TerminateJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JOB_OBJECT_LIMIT_ACTIVE_PROCESS, JOB_OBJECT_LIMIT_JOB_MEMORY,
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        },
        Threading::{
            CreateMutexW, CreateProcessW, DeleteProcThreadAttributeList, GetCurrentProcess,
            GetExitCodeProcess, InitializeProcThreadAttributeList, ReleaseMutex, ResumeThread,
            TerminateProcess, UpdateProcThreadAttribute, WaitForSingleObject, CREATE_NO_WINDOW,
            CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, EXTENDED_STARTUPINFO_PRESENT, INFINITE,
            PROCESS_INFORMATION, PROC_THREAD_ATTRIBUTE_ALL_APPLICATION_PACKAGES_POLICY,
            PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES,
            STARTF_USESTDHANDLES, STARTUPINFOEXW,
        },
    },
};

struct Handle(HANDLE);
impl Handle {
    fn new(handle: HANDLE) -> io::Result<Self> {
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            Err(io::Error::last_os_error())
        } else {
            Ok(Self(handle))
        }
    }
}
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}

struct CapabilitySid(*mut core::ffi::c_void);
impl Drop for CapabilitySid {
    fn drop(&mut self) {
        unsafe {
            LocalFree(self.0);
        }
    }
}

fn derive_capability(capability: &WindowsCapability) -> io::Result<CapabilitySid> {
    let name = wide(match capability {
        WindowsCapability::RegistryRead => "registryRead",
    });
    let mut groups = null_mut();
    let mut group_count = 0;
    let mut capabilities = null_mut();
    let mut capability_count = 0;
    check("DeriveCapabilitySidsFromName", unsafe {
        DeriveCapabilitySidsFromName(
            name.as_ptr(),
            &mut groups,
            &mut group_count,
            &mut capabilities,
            &mut capability_count,
        )
    })?;
    for index in 0..group_count {
        unsafe {
            LocalFree(*groups.add(index as usize));
        }
    }
    unsafe {
        LocalFree(groups.cast());
    }
    let result = if capability_count == 1 {
        Ok(CapabilitySid(unsafe { *capabilities }))
    } else {
        for index in 0..capability_count {
            unsafe {
                LocalFree(*capabilities.add(index as usize));
            }
        }
        Err(io::Error::other(
            "Windows capability does not have one application SID",
        ))
    };
    unsafe {
        LocalFree(capabilities.cast());
    }
    result
}

struct Container {
    name: Vec<u16>,
    sid: *mut core::ffi::c_void,
}
impl Container {
    fn open(name: &str) -> io::Result<Self> {
        let name = wide(name);
        let mut sid = null_mut();
        let result = unsafe {
            CreateAppContainerProfile(
                name.as_ptr(),
                name.as_ptr(),
                name.as_ptr(),
                null(),
                0,
                &mut sid,
            )
        };
        if result == 0x8007_00b7_u32 as i32 {
            hresult(unsafe { DeriveAppContainerSidFromAppContainerName(name.as_ptr(), &mut sid) })?;
        } else {
            hresult(result)?;
        }
        Ok(Self { name, sid })
    }
    fn identity(&self) -> io::Result<String> {
        let mut text = null_mut();
        check("ConvertSidToStringSidW", unsafe {
            ConvertSidToStringSidW(self.sid, &mut text)
        })?;
        let length = unsafe { (0..256).find(|index| *text.add(*index) == 0) };
        let result = length
            .ok_or_else(|| io::Error::other("invalid AppContainer SID"))
            .and_then(|length| {
                String::from_utf16(unsafe { std::slice::from_raw_parts(text, length) })
                    .map_err(io::Error::other)
            });
        unsafe {
            LocalFree(text.cast());
        }
        result
    }
}
impl Drop for Container {
    fn drop(&mut self) {
        unsafe {
            FreeSid(self.sid);
            DeleteAppContainerProfile(self.name.as_ptr());
        }
    }
}

struct Attributes {
    words: Vec<usize>,
}
impl Attributes {
    fn new() -> io::Result<Self> {
        let mut length = 0;
        unsafe {
            InitializeProcThreadAttributeList(null_mut(), 3, 0, &mut length);
        }
        if length == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut words = vec![0_usize; length.div_ceil(size_of::<usize>())];
        check("InitializeProcThreadAttributeList", unsafe {
            InitializeProcThreadAttributeList(words.as_mut_ptr().cast(), 3, 0, &mut length)
        })?;
        Ok(Self { words })
    }
    fn pointer(&mut self) -> *mut core::ffi::c_void {
        self.words.as_mut_ptr().cast()
    }
    fn add<T>(&mut self, attribute: u32, value: &T) -> io::Result<()> {
        self.add_slice(attribute, std::slice::from_ref(value))
    }
    fn add_slice<T>(&mut self, attribute: u32, value: &[T]) -> io::Result<()> {
        check("UpdateProcThreadAttribute", unsafe {
            UpdateProcThreadAttribute(
                self.pointer(),
                0,
                attribute as usize,
                value.as_ptr().cast(),
                std::mem::size_of_val(value),
                null_mut(),
                null(),
            )
        })
    }
}
impl Drop for Attributes {
    fn drop(&mut self) {
        unsafe {
            DeleteProcThreadAttributeList(self.pointer());
        }
    }
}

struct Lease(Handle);
impl Drop for Lease {
    fn drop(&mut self) {
        unsafe {
            ReleaseMutex(self.0 .0);
        }
    }
}

pub(super) fn run(spec: &Spec) -> io::Result<u8> {
    let _bundle_lease = spec
        .bundle_lease
        .as_ref()
        .map(|path| super::super::plugin_bundles::lease(path, true))
        .transpose()?;
    if !spec.directory.is_absolute()
        || !spec.data.is_absolute()
        || !(16..=1024).contains(&spec.memory_mb)
        || spec.identity.is_empty()
        || spec.identity.len() > 1024
        || spec.args.len() > 64
        || spec.windows_capabilities.len() > 1
    {
        return Err(io::Error::other(
            "invalid external plugin sandbox specification",
        ));
    }
    let program = spec.directory.join(&spec.artifact);
    let files = WorkspaceFiles::open(spec.directory.clone())?;
    files.check_system_path(&program)?;
    // The profile path separates two users' or profiles' copies of the same plugin identity.
    let key = spec
        .data
        .as_os_str()
        .encode_wide()
        .flat_map(u16::to_le_bytes)
        .collect::<Vec<_>>();
    let digest = Sha256::digest(&key);
    let name = format!(
        "Hydra.Plugin.{}",
        &super::super::external::hex(&digest)[..40]
    );
    let mutex = wide(&format!("Local\\{name}"));
    let lease = Handle::new(unsafe { CreateMutexW(null(), 0, mutex.as_ptr()) })?;
    let waited = unsafe { WaitForSingleObject(lease.0, 0) };
    if waited != WAIT_OBJECT_0 && waited != 0x80 {
        return Err(io::Error::other(
            "external plugin sandbox is already in use",
        ));
    }
    let _lease = Lease(lease);
    let container = Container::open(&name)?;
    let identity = container.identity()?;
    let bundle = PluginTree::open(spec.directory.clone(), false)
        .map_err(|error| io::Error::other(format!("open plugin bundle: {error}")))?;
    if super::super::external::tree_digest(&spec.directory)? != spec.bundle_sha256 {
        return Err(io::Error::other(
            "external plugin bundle changed before launch",
        ));
    }
    // Windows appends these package directories to the supplied LOCALAPPDATA root.
    let data_files = WorkspaceFiles::open(spec.data.clone())?;
    let mut redirected = spec.data.clone();
    for part in ["Packages", &name.to_ascii_lowercase(), "AC", "Temp"] {
        redirected.push(part);
        data_files.open_private_directory(&redirected, true)?;
    }
    let data = PluginTree::open(spec.data.clone(), false)
        .map_err(|error| io::Error::other(format!("open plugin data: {error}")))?;
    data.protect_private_data()
        .map_err(|error| io::Error::other(format!("protect private plugin data: {error}")))?;
    drop(data);
    let data = PluginTree::open(spec.data.clone(), true)
        .map_err(|error| io::Error::other(format!("open private plugin data: {error}")))?;
    bundle
        .grant(&identity, false)
        .map_err(|error| io::Error::other(format!("grant bundle access: {error}")))?;
    data.grant(&identity, true)
        .map_err(|error| io::Error::other(format!("grant private data access: {error}")))?;
    drop(data);

    let job = Handle::new(unsafe { CreateJobObjectW(null(), null()) })?;
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
        | JOB_OBJECT_LIMIT_ACTIVE_PROCESS
        | JOB_OBJECT_LIMIT_JOB_MEMORY;
    limits.BasicLimitInformation.ActiveProcessLimit = 1;
    limits.JobMemoryLimit = spec.memory_mb * 1024 * 1024;
    check("SetInformationJobObject", unsafe {
        SetInformationJobObject(
            job.0,
            JobObjectExtendedLimitInformation,
            (&limits as *const _ as *const core::ffi::c_void).cast(),
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
    })?;
    let stdin = duplicate(STD_INPUT_HANDLE)?;
    let stdout = duplicate(STD_OUTPUT_HANDLE)?;
    let stderr = duplicate(STD_ERROR_HANDLE)?;
    let handles = [stdin.0, stdout.0, stderr.0];
    let capability_sids: Vec<_> = spec
        .windows_capabilities
        .iter()
        .map(derive_capability)
        .collect::<io::Result<_>>()?;
    let mut capability_entries: Vec<_> = capability_sids
        .iter()
        .map(|sid| SID_AND_ATTRIBUTES {
            Sid: sid.0,
            Attributes: 4,
        })
        .collect();
    let caps = SECURITY_CAPABILITIES {
        AppContainerSid: container.sid,
        Capabilities: if capability_entries.is_empty() {
            null_mut()
        } else {
            capability_entries.as_mut_ptr()
        },
        CapabilityCount: capability_entries.len() as u32,
        ..Default::default()
    };
    let lpac = 1_u32;
    let mut attributes = Attributes::new()?;
    attributes.add(PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES, &caps)?;
    attributes.add(PROC_THREAD_ATTRIBUTE_ALL_APPLICATION_PACKAGES_POLICY, &lpac)?;
    attributes.add_slice(PROC_THREAD_ATTRIBUTE_HANDLE_LIST, &handles)?;
    let mut startup = STARTUPINFOEXW::default();
    startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
    startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    startup.StartupInfo.hStdInput = stdin.0;
    startup.StartupInfo.hStdOutput = stdout.0;
    startup.StartupInfo.hStdError = stderr.0;
    startup.lpAttributeList = attributes.pointer();
    let executable = wide(program.as_os_str());
    let mut argv = vec![quote(program.as_os_str().to_string_lossy().as_ref())];
    argv.extend(spec.args.iter().map(|arg| quote(arg)));
    let mut command = wide(&argv.join(" "));
    if command.len() > 32767 {
        return Err(io::Error::other("external plugin command is too long"));
    }
    let root = env::var_os("SystemRoot")
        .ok_or_else(|| io::Error::other("Windows system directory is unavailable"))?;
    let mut environment = Vec::new();
    for (key, value) in [
        ("APPDATA", spec.data.as_os_str()),
        ("HYDRA_PLUGIN_DATA", spec.data.as_os_str()),
        ("HYDRA_PLUGIN_ROOT", spec.directory.as_os_str()),
        ("LOCALAPPDATA", spec.data.as_os_str()),
        ("SystemRoot", root.as_os_str()),
        ("TEMP", spec.data.as_os_str()),
        ("TMP", spec.data.as_os_str()),
        ("USERPROFILE", spec.data.as_os_str()),
    ] {
        environment.extend(wide(&format!("{key}={}", value.to_string_lossy())));
    }
    environment.push(0);
    let cwd = wide(spec.data.as_os_str());
    let mut info = PROCESS_INFORMATION::default();
    check("CreateProcessW", unsafe {
        CreateProcessW(
            executable.as_ptr(),
            command.as_mut_ptr(),
            null(),
            null(),
            1,
            CREATE_SUSPENDED
                | CREATE_NO_WINDOW
                | EXTENDED_STARTUPINFO_PRESENT
                | CREATE_UNICODE_ENVIRONMENT,
            environment.as_ptr().cast(),
            cwd.as_ptr(),
            &startup.StartupInfo,
            &mut info,
        )
    })?;
    let process = Handle::new(info.hProcess)?;
    let thread = Handle::new(info.hThread)?;
    let started = check("AssignProcessToJobObject", unsafe {
        AssignProcessToJobObject(job.0, process.0)
    })
    .and_then(|()| {
        if unsafe { ResumeThread(thread.0) } == u32::MAX {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    });
    if let Err(error) = started {
        unsafe {
            TerminateProcess(process.0, 1);
            WaitForSingleObject(process.0, INFINITE);
        }
        return Err(error);
    }
    drop(bundle);
    if unsafe { WaitForSingleObject(process.0, INFINITE) } != WAIT_OBJECT_0 {
        return Err(io::Error::last_os_error());
    }
    let mut exit = 0;
    check("GetExitCodeProcess", unsafe {
        GetExitCodeProcess(process.0, &mut exit)
    })?;
    check("TerminateJobObject", unsafe {
        TerminateJobObject(job.0, exit)
    })?;
    if exit > 255 {
        eprintln!("external plugin exited with Windows status 0x{exit:08x}");
    }
    Ok(if exit <= 255 { exit as u8 } else { 1 })
}

fn duplicate(kind: u32) -> io::Result<Handle> {
    let mut result = null_mut();
    let process = unsafe { GetCurrentProcess() };
    check("DuplicateHandle", unsafe {
        DuplicateHandle(
            process,
            GetStdHandle(kind),
            process,
            &mut result,
            0,
            1,
            DUPLICATE_SAME_ACCESS,
        )
    })?;
    Handle::new(result)
}

fn wide(value: impl AsRef<std::ffi::OsStr>) -> Vec<u16> {
    value.as_ref().encode_wide().chain(Some(0)).collect()
}
fn check(operation: &str, ok: i32) -> io::Result<()> {
    if ok == 0 {
        Err(io::Error::other(format!(
            "{operation}: {}",
            io::Error::last_os_error()
        )))
    } else {
        Ok(())
    }
}
fn hresult(code: i32) -> io::Result<()> {
    if code >= 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(code & 0xffff))
    }
}

fn quote(value: &str) -> String {
    let mut result = String::from("\"");
    let mut slashes = 0;
    for ch in value.chars() {
        if ch == '\\' {
            slashes += 1;
            continue;
        }
        result.extend(std::iter::repeat_n(
            '\\',
            if ch == '"' { slashes * 2 + 1 } else { slashes },
        ));
        result.push(ch);
        slashes = 0;
    }
    result.extend(std::iter::repeat_n('\\', slashes * 2));
    result.push('"');
    result
}
