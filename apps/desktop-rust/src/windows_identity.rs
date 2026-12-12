//! Windows Shell registration for the separately installed Rust executable.

use std::{
    ffi::OsString,
    io,
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::{Path, PathBuf},
    ptr,
};
use windows::{
    core::{Interface, GUID, HSTRING},
    Win32::{
        Storage::EnhancedStorage::PKEY_AppUserModel_ID,
        System::{
            Com::{
                CoCreateInstance, CoTaskMemFree, IPersistFile, StructuredStorage::PROPVARIANT,
                CLSCTX_INPROC_SERVER, STGM_READ,
            },
            Variant::VT_LPWSTR,
        },
        UI::Shell::{
            FOLDERID_Desktop, FOLDERID_Profile, FOLDERID_Programs, IShellLinkW,
            PropertiesSystem::IPropertyStore, SHGetKnownFolderPath, SHStrDupW,
            SetCurrentProcessExplicitAppUserModelID, ShellLink, KF_FLAG_CREATE, KF_FLAG_DEFAULT,
            KNOWN_FOLDER_FLAG, SLGP_RAWPATH,
        },
    },
};

const LINK_NAME: &str = "Hydra Harness (Rust).lnk";

pub fn set_process_identity(app_id: &str) -> windows::core::Result<()> {
    // Windows reads the app ID when a window first joins the taskbar.
    unsafe { SetCurrentProcessExplicitAppUserModelID(&HSTRING::from(app_id)) }
}

pub fn install(app_id: &str, node: &Path, cli: &Path) -> io::Result<[PathBuf; 2]> {
    if [node, cli]
        .iter()
        .any(|path| !path.is_absolute() || !path.is_file())
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Run hydra desktop --install-shortcut from an installed Hydra CLI",
        ));
    }
    let arguments = launch_arguments(node, cli);
    install_arguments(app_id, arguments)
}

#[cfg(feature = "rust-host")]
pub fn install_native(app_id: &str) -> io::Result<[PathBuf; 2]> {
    install_arguments(app_id, HSTRING::new())
}

fn install_arguments(app_id: &str, arguments: HSTRING) -> io::Result<[PathBuf; 2]> {
    let executable = std::env::current_exe()?;
    crate::sign_in::with_windows_shell(|| {
        let directory = known_folder(&FOLDERID_Profile, KF_FLAG_CREATE)?;
        let destinations = [
            known_folder(&FOLDERID_Programs, KF_FLAG_CREATE)?.join(LINK_NAME),
            known_folder(&FOLDERID_Desktop, KF_FLAG_CREATE)?.join(LINK_NAME),
        ];
        for destination in &destinations {
            install_link(destination, app_id, &executable, &arguments, &directory)?;
        }
        Ok(destinations)
    })
}

pub fn is_registered(app_id: &str) -> io::Result<bool> {
    crate::sign_in::with_windows_shell(|| {
        let programs = known_folder(&FOLDERID_Programs, KF_FLAG_DEFAULT)?;
        let shortcut = programs.join(LINK_NAME);
        if !shortcut.try_exists()? {
            return Ok(false);
        }
        let link = load_link(&shortcut)?;
        Ok(
            matches_id(&link, app_id)?
                && same_path(&link_target(&link)?, &std::env::current_exe()?),
        )
    })
}

fn launch_arguments(node: &Path, cli: &Path) -> HSTRING {
    let mut wide = "--launch".encode_utf16().collect::<Vec<_>>();
    for path in [node, cli] {
        // Windows file paths cannot contain a quote or end in a directory separator.
        wide.extend(" \"".encode_utf16());
        wide.extend(path.as_os_str().encode_wide());
        wide.push(u16::from(b'"'));
    }
    HSTRING::from_wide(&wide)
}

fn known_folder(id: &GUID, flags: KNOWN_FOLDER_FLAG) -> windows::core::Result<PathBuf> {
    unsafe {
        let path = SHGetKnownFolderPath(id, flags, None)?;
        let folder = OsString::from_wide(path.as_wide());
        CoTaskMemFree(Some(path.as_ptr().cast()));
        Ok(folder.into())
    }
}

fn install_link(
    destination: &Path,
    app_id: &str,
    target: &Path,
    args: &HSTRING,
    directory: &Path,
) -> io::Result<()> {
    if destination.try_exists()? {
        if !owned_link(destination, app_id)? {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!("Another shortcut already uses {}", destination.display()),
            ));
        }
        if verify_link(destination, app_id, target, args, directory).is_ok() {
            return Ok(());
        }
    }
    let temporary = destination.with_file_name(format!("Hydra-{}.lnk", uuid::Uuid::new_v4()));
    let result = (|| {
        write_link(&temporary, app_id, target, args, directory)?;
        verify_link(&temporary, app_id, target, args, directory)?;
        std::fs::rename(&temporary, destination)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    result
}

fn write_link(
    path: &Path,
    app_id: &str,
    target: &Path,
    args: &HSTRING,
    directory: &Path,
) -> windows::core::Result<()> {
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        let target = HSTRING::from(target.as_os_str());
        link.SetPath(&target)?;
        link.SetArguments(args)?;
        link.SetWorkingDirectory(&HSTRING::from(directory.as_os_str()))?;
        link.SetDescription(windows::core::w!("Open Hydra Harness Desktop"))?;
        link.SetIconLocation(&target, 0)?;

        let store: IPropertyStore = link.cast()?;
        let mut property = PROPVARIANT::default();
        let value = SHStrDupW(&HSTRING::from(app_id))?;
        let fields = &mut *property.Anonymous.Anonymous;
        fields.Anonymous.pwszVal = value;
        fields.vt = VT_LPWSTR;
        store.SetValue(&PKEY_AppUserModel_ID, &property)?;
        store.Commit()?;

        let persist: IPersistFile = link.cast()?;
        persist.Save(&HSTRING::from(path.as_os_str()), false)
    }
}

fn load_link(path: &Path) -> windows::core::Result<IShellLinkW> {
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        let persist: IPersistFile = link.cast()?;
        persist.Load(&HSTRING::from(path.as_os_str()), STGM_READ)?;
        Ok(link)
    }
}

fn matches_id(link: &IShellLinkW, app_id: &str) -> windows::core::Result<bool> {
    unsafe {
        let store: IPropertyStore = link.cast()?;
        let property = store.GetValue(&PKEY_AppUserModel_ID)?;
        if property.vt() != VT_LPWSTR {
            return Ok(false);
        }
        let value = property.Anonymous.Anonymous.Anonymous.pwszVal;
        Ok(!value.is_null() && value.as_wide() == &*HSTRING::from(app_id))
    }
}

fn owned_link(path: &Path, app_id: &str) -> windows::core::Result<bool> {
    matches_id(&load_link(path)?, app_id)
}

fn verify_link(
    path: &Path,
    app_id: &str,
    target: &Path,
    args: &HSTRING,
    directory: &Path,
) -> io::Result<()> {
    let link = load_link(path)?;
    let mut command = vec![0; 32768];
    let mut working = vec![0; 32768];
    unsafe {
        link.GetArguments(&mut command)?;
        link.GetWorkingDirectory(&mut working)?;
    }
    let wide_path = |value: &[u16]| PathBuf::from(OsString::from_wide(wide_text(value)));
    if !matches_id(&link, app_id)?
        || !same_path(&link_target(&link)?, target)
        || wide_text(&command) != &**args
        || !same_path(&wide_path(&working), directory)
    {
        return Err(io::Error::other(
            "Windows did not preserve the Hydra shortcut properties",
        ));
    }
    Ok(())
}

fn link_target(link: &IShellLinkW) -> windows::core::Result<PathBuf> {
    let mut target = vec![0; 32768];
    unsafe { link.GetPath(&mut target, ptr::null_mut(), SLGP_RAWPATH.0 as u32)? };
    Ok(OsString::from_wide(wide_text(&target)).into())
}

fn wide_text(value: &[u16]) -> &[u16] {
    value.split(|unit| *unit == 0).next().unwrap_or(&[])
}

fn same_path(left: &Path, right: &Path) -> bool {
    left.canonicalize()
        .ok()
        .zip(right.canonicalize().ok())
        .is_some_and(|(left, right)| left == right)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use windows::{
        core::PCWSTR,
        Win32::{
            Foundation::{LocalFree, HLOCAL},
            UI::Shell::CommandLineToArgvW,
        },
    };

    #[test]
    fn shell_link_preserves_identity_and_host_paths() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let directory = temp.path();
        let executable = std::env::current_exe()?;
        let cli = directory.join("Hydra's héllo # workspace.js");
        fs::write(&cli, "")?;
        let first = launch_arguments(&executable, &cli);
        let shortcut = directory.join(LINK_NAME);
        let app_id = "engineer.maihongphong.hydra.preview.fixture";
        crate::sign_in::with_windows_shell(|| {
            install_link(&shortcut, app_id, &executable, &first, directory)?;
            let args = HSTRING::from(format!("hydra.exe {first}"));
            unsafe {
                let mut count = 0;
                let values = CommandLineToArgvW(PCWSTR(args.as_ptr()), &mut count);
                if values.is_null() {
                    return Err(io::Error::last_os_error());
                }
                let actual = std::slice::from_raw_parts(values, count as usize)
                    .iter()
                    .map(|value| OsString::from_wide(value.as_wide()))
                    .collect::<Vec<_>>();
                let _ = LocalFree(Some(HLOCAL(values.cast())));
                assert_eq!(
                    actual,
                    [
                        "hydra.exe".into(),
                        "--launch".into(),
                        executable.as_os_str().to_owned(),
                        cli.as_os_str().to_owned()
                    ]
                );
            }
            let other = "engineer.maihongphong.hydra.preview.other-fixture";
            assert_eq!(
                install_link(&shortcut, other, &executable, &first, directory)
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::AlreadyExists
            );
            let changed = directory.join("next cli.js");
            fs::write(&changed, "")?;
            let updated = launch_arguments(&executable, &changed);
            install_link(&shortcut, app_id, &executable, &updated, directory)?;
            verify_link(&shortcut, app_id, &executable, &updated, directory)
        })
    }
}
