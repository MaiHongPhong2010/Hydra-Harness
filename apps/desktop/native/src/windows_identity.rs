use std::ffi::{OsStr, OsString};
use std::io;
use std::mem::ManuallyDrop;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use tao::platform::windows::WindowExtWindows;
use tao::window::Window;
use windows::Win32::Foundation::{HWND, PROPERTYKEY};
use windows::Win32::Storage::EnhancedStorage::PKEY_AppUserModel_ID;
use windows::Win32::System::Com::StructuredStorage::{
    PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0, PropVariantClear,
    PropVariantToStringAlloc,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoTaskMemFree, CoUninitialize, IPersistFile, STGM_READ,
};
use windows::Win32::System::Variant::VT_LPWSTR;
use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow};
use windows::Win32::UI::Shell::{
    FOLDERID_Desktop, FOLDERID_Programs, IShellLinkW, KNOWN_FOLDER_FLAG, SHCNE_CREATE,
    SHCNE_UPDATEITEM, SHCNF_FLUSH, SHCNF_PATHW, SHChangeNotify, SHGetKnownFolderPath, SHStrDupW,
    SetCurrentProcessExplicitAppUserModelID, ShellLink,
};
use windows::core::{Interface, PCWSTR, PWSTR, w};

pub(crate) const APP_ID: &str = "org.hydraharness.desktop.window";

pub(crate) struct Identity {
    executable: PathBuf,
    icon: PathBuf,
    arguments: OsString,
}

impl Identity {
    pub(crate) fn new(node: &Path, entry: &Path, host: &Path) -> io::Result<Self> {
        let executable = std::env::current_exe()?;
        let icon = host.with_file_name("assets").join("hydra.ico");
        let mut arguments = OsString::new();
        for (flag, value) in [("--node", node), ("--entry", entry), ("--host", host)] {
            if !arguments.is_empty() {
                arguments.push(" ");
            }
            arguments.push(format!("{flag} \""));
            arguments.push(value);
            arguments.push("\"");
        }
        Ok(Self {
            executable,
            icon,
            arguments,
        })
    }

    pub(crate) fn identify_process() -> windows::core::Result<()> {
        let id = wide(APP_ID);
        unsafe { SetCurrentProcessExplicitAppUserModelID(PCWSTR(id.as_ptr())) }
    }

    pub(crate) fn identify_window(window: &Window) -> windows::core::Result<()> {
        let _apartment = ComApartment::enter()?;
        let properties: IPropertyStore =
            unsafe { SHGetPropertyStoreForWindow(HWND(window.hwnd() as _))? };
        set_text(&properties, &PKEY_AppUserModel_ID, APP_ID)
    }

    pub(crate) fn ensure_start_shortcut(&self, home: &Path) -> windows::core::Result<()> {
        let shortcut = start_shortcut()?;
        if !shortcut.is_file() {
            self.save_start_shortcut(&shortcut, home)?;
        }
        Ok(())
    }

    pub(crate) fn install_shortcut(&self, home: &Path) -> windows::core::Result<PathBuf> {
        self.save_start_shortcut(&start_shortcut()?, home)?;
        let desktop =
            unsafe { SHGetKnownFolderPath(&FOLDERID_Desktop, KNOWN_FOLDER_FLAG(0), None)? };
        let path = PathBuf::from(take_string(desktop)).join("Hydra Harness.lnk");
        self.save_shortcut(&path, home)?;
        Ok(path)
    }

    fn save_start_shortcut(&self, path: &Path, home: &Path) -> windows::core::Result<()> {
        let change = if path.is_file() {
            SHCNE_UPDATEITEM
        } else {
            SHCNE_CREATE
        };
        self.save_shortcut(path, home)?;
        let path = wide(path);
        unsafe {
            SHChangeNotify(
                change,
                SHCNF_PATHW | SHCNF_FLUSH,
                Some(path.as_ptr().cast()),
                None,
            )
        };
        Ok(())
    }

    fn save_shortcut(&self, target: &Path, home: &Path) -> windows::core::Result<()> {
        let _apartment = ComApartment::enter()?;
        let executable = wide(&self.executable);
        let icon = wide(&self.icon);
        let args = wide(&self.arguments);
        let cwd = wide(home);
        let shortcut = wide(target);
        unsafe {
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            link.SetPath(PCWSTR(executable.as_ptr()))?;
            link.SetArguments(PCWSTR(args.as_ptr()))?;
            link.SetWorkingDirectory(PCWSTR(cwd.as_ptr()))?;
            link.SetIconLocation(PCWSTR(icon.as_ptr()), 0)?;
            link.SetDescription(w!("Open Hydra Harness Desktop"))?;
            let properties = link.cast::<IPropertyStore>()?;
            set_text(&properties, &PKEY_AppUserModel_ID, APP_ID)?;
            properties.Commit()?;
            link.cast::<IPersistFile>()?
                .Save(PCWSTR(shortcut.as_ptr()), true)?;
            let readback: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            readback
                .cast::<IPersistFile>()?
                .Load(PCWSTR(shortcut.as_ptr()), STGM_READ)?;
            let mut saved = readback
                .cast::<IPropertyStore>()?
                .GetValue(&PKEY_AppUserModel_ID)?;
            let saved_id = PropVariantToStringAlloc(&saved).map(take_string);
            PropVariantClear(&mut saved)?;
            let mut saved_target = vec![0; 32_768];
            readback.GetPath(&mut saved_target, std::ptr::null_mut(), 0)?;
            let mut saved_args = vec![0; 32_768];
            readback.GetArguments(&mut saved_args)?;
            let mut saved_icon = vec![0; 32_768];
            let mut icon_index = -1;
            readback.GetIconLocation(&mut saved_icon, &mut icon_index)?;
            if saved_id? != APP_ID
                || wide_slice_path(&saved_target) != self.executable
                || wide_slice_path(&saved_args).as_os_str() != self.arguments
                || wide_slice_path(&saved_icon) != self.icon
                || icon_index != 0
            {
                return Err(windows::core::Error::new(
                    windows::core::HRESULT(0x80004005_u32 as i32),
                    "Windows did not retain the Hydra shortcut identity or executable",
                ));
            }
            Ok(())
        }
    }
}

fn start_shortcut() -> windows::core::Result<PathBuf> {
    let programs = unsafe { SHGetKnownFolderPath(&FOLDERID_Programs, KNOWN_FOLDER_FLAG(0), None)? };
    Ok(PathBuf::from(take_string(programs)).join("Hydra Harness.lnk"))
}

pub(crate) fn toast_shortcut_exists() -> bool {
    start_shortcut().is_ok_and(|path| path.is_file())
}

#[cfg(test)]
mod tests {
    use super::Identity;

    #[test]
    fn rust_shortcut_round_trips_through_windows_shell() {
        let source = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap();
        let entry = source.join("native-host.cjs");
        let executable = std::env::current_exe().unwrap();
        let identity = Identity::new(&executable, &entry, &entry).unwrap();
        let mut salt = [0u8; 8];
        getrandom::fill(&mut salt).unwrap();
        let link = std::env::temp_dir().join(format!(
            "hydra-shortcut-{:016x}.lnk",
            u64::from_le_bytes(salt)
        ));
        let result = identity.save_shortcut(&link, source);
        if link.is_file() {
            std::fs::remove_file(&link).unwrap();
        }
        result.unwrap();
    }
}

struct ComApartment;

impl ComApartment {
    fn enter() -> windows::core::Result<Self> {
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()? };
        Ok(Self)
    }
}

impl Drop for ComApartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() }
    }
}

fn wide(value: impl AsRef<OsStr>) -> Vec<u16> {
    value.as_ref().encode_wide().chain([0]).collect()
}

fn wide_slice_path(value: &[u16]) -> PathBuf {
    PathBuf::from(OsString::from_wide(
        value.split(|unit| *unit == 0).next().unwrap_or_default(),
    ))
}

fn take_string(value: PWSTR) -> OsString {
    unsafe {
        let owned = OsString::from_wide(value.as_wide());
        CoTaskMemFree(Some(value.0.cast()));
        owned
    }
}

fn set_text(
    store: &IPropertyStore,
    key: &PROPERTYKEY,
    text: impl AsRef<OsStr>,
) -> windows::core::Result<()> {
    let text = wide(text);
    let owned = unsafe { SHStrDupW(PCWSTR(text.as_ptr()))? };
    let mut variant = PROPVARIANT {
        Anonymous: PROPVARIANT_0 {
            Anonymous: ManuallyDrop::new(PROPVARIANT_0_0 {
                vt: VT_LPWSTR,
                Anonymous: PROPVARIANT_0_0_0 { pwszVal: owned },
                ..Default::default()
            }),
        },
    };
    let result = unsafe { store.SetValue(key, &variant) };
    let cleared = unsafe { PropVariantClear(&mut variant) };
    result.and(cleared)
}
