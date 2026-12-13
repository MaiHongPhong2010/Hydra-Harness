//! Dedicated native profile format and the exclusive Host writer lease.

use cap_std::fs::{Dir, OpenOptions};
use hydra_desktop_rust::files::WorkspaceFiles;
use serde::Deserialize;
use std::{
    fs::File,
    io::{self, Write},
    path::{Component, Path},
};

const MARKER: &str = ".hydra-rust-chat";
const DESCRIPTOR: &str = "descriptor.json";
const WRITER: &str = "writer.lock";
const MAX_DESCRIPTOR_BYTES: usize = 256;
const READY: &[u8] = b"{\"formatVersion\":1,\"runtime\":\"hydra-native\",\"state\":\"ready\"}\n";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Descriptor {
    format_version: u64,
    runtime: String,
    state: String,
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "Rust chat writes require a dedicated profile with a supported Rust profile format",
    )
}

fn files(profile: &Path) -> io::Result<WorkspaceFiles> {
    WorkspaceFiles::open(profile.to_owned()).map_err(|_| invalid())
}

fn approved_inputs(dir: &Dir, from_settings: bool, staging: Option<&str>) -> io::Result<()> {
    for entry in dir.entries().map_err(|_| invalid())? {
        let entry = entry.map_err(|_| invalid())?;
        let name = entry.file_name();
        if name.to_str().is_some_and(|name| Some(name) == staging) {
            continue;
        }
        let kind = entry.file_type().map_err(|_| invalid())?;
        let approved = from_settings
            && match name.to_str() {
                Some(
                    super::profile::FILE
                    | super::credentials::FILE
                    | super::credentials::ENV_FILE
                    | super::external_policy::FILE
                    | super::plugin_bundles::FILE
                    | super::plugin_bundles::LOCK_FILE
                    | super::deepseek::ID_FILE
                    | super::personalization::INSTRUCTIONS_FILE,
                ) => kind.is_file(),
                Some("skills" | "plugins" | "memories") => kind.is_dir(),
                _ => false,
            };
        if !approved {
            return Err(invalid());
        }
    }
    Ok(())
}

fn validate(files: &WorkspaceFiles) -> io::Result<()> {
    let marker = files.root.join(MARKER);
    let dir = files
        .open_private_directory(&marker, false)
        .map_err(|_| invalid())?;
    for entry in dir.entries().map_err(|_| invalid())? {
        let entry = entry.map_err(|_| invalid())?;
        if !matches!(entry.file_name().to_str(), Some(DESCRIPTOR | WRITER))
            || !entry.file_type().map_err(|_| invalid())?.is_file()
        {
            return Err(invalid());
        }
    }
    let bytes = files
        .snapshot(&marker.join(DESCRIPTOR), MAX_DESCRIPTOR_BYTES)
        .map_err(|_| invalid())?
        .ok_or_else(invalid)?
        .bytes;
    let descriptor: Descriptor = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    if descriptor.format_version != 1
        || descriptor.runtime != "hydra-native"
        || descriptor.state != "ready"
    {
        return Err(invalid());
    }
    files
        .check_empty_file(&marker.join(WRITER))
        .map_err(|_| invalid())
}

fn present(dir: &Dir) -> io::Result<bool> {
    match dir.symlink_metadata(MARKER) {
        Ok(metadata) if metadata.is_dir() => Ok(true),
        Ok(_) => Err(invalid()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(invalid()),
    }
}

/// Validate an existing profile without creating a marker or taking the Host writer lease.
pub(super) fn check_home(profile: &Path, from_settings: bool) -> io::Result<()> {
    let files = files(profile)?;
    let dir = files
        .open_private_directory(profile, false)
        .map_err(|_| invalid())?;
    if present(&dir)? {
        validate(&files)
    } else {
        approved_inputs(&dir, from_settings, None)
    }
}

fn create_root(profile: &Path) -> io::Result<()> {
    if !profile.is_absolute()
        || profile
            .components()
            .any(|part| matches!(part, Component::ParentDir | Component::CurDir))
    {
        return Err(invalid());
    }
    let mut missing = Vec::new();
    let mut current = profile;
    loop {
        match std::fs::symlink_metadata(current) {
            Ok(_) => break,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                missing.push(current.to_owned());
                current = current.parent().ok_or_else(invalid)?;
            }
            Err(_) => return Err(invalid()),
        }
    }
    let files = files(current)?;
    for path in missing.iter().rev() {
        files
            .open_private_directory(path, true)
            .map_err(|_| invalid())?;
    }
    Ok(())
}

/// Initialize only an empty directory or the same approved bootstrap inputs accepted by Chat.
pub(super) fn prepare_home(profile: &Path, from_settings: bool) -> io::Result<()> {
    create_root(profile)?;
    let files = files(profile)?;
    let dir = files
        .open_private_directory(profile, false)
        .map_err(|_| invalid())?;
    if present(&dir)? {
        return validate(&files);
    }
    approved_inputs(&dir, from_settings, None)?;
    let staging = format!(".hydra-rust-format-{}.tmp", uuid::Uuid::new_v4());
    #[cfg(unix)]
    let builder = {
        use cap_std::fs::DirBuilderExt;
        let mut builder = cap_std::fs::DirBuilder::new();
        builder.mode(0o700);
        builder
    };
    #[cfg(windows)]
    let builder = cap_std::fs::DirBuilder::new();
    dir.create_dir_with(&staging, &builder)
        .map_err(|_| invalid())?;
    let stage = files.open_private_directory(&profile.join(&staging), false)?;
    let mut publishing = false;
    let result = (|| {
        for (name, contents) in [(DESCRIPTOR, READY), (WRITER, b"".as_slice())] {
            let mut options = OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use cap_std::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut file = stage.open_with(name, &options)?;
            file.write_all(contents)?;
            file.sync_all()?;
        }
        #[cfg(unix)]
        stage.open(".")?.sync_all()?;
        approved_inputs(&dir, from_settings, Some(&staging))?;
        publishing = true;
        files.rename(&profile.join(&staging), MARKER)?;
        #[cfg(unix)]
        dir.open(".")?.sync_all()?;
        validate(&files)
    })();
    if result.is_err() && !publishing {
        // Only these two files and the random directory belong to this initializer.
        let _ = stage.remove_file(DESCRIPTOR);
        let _ = stage.remove_file(WRITER);
        let _ = dir.remove_dir(&staging);
    }
    result.map_err(|_| invalid())
}

/// Plugin management validates ready profiles without competing for their active Chat writer.
pub(super) fn guard_plugin_management(profile: &Path) -> io::Result<()> {
    prepare_home(profile, true)
}

/// Refuse legacy or unsupported profiles before opening settings, credentials, or session data.
pub(super) fn acquire_chat(profile: &Path, from_settings: bool) -> io::Result<File> {
    prepare_home(profile, from_settings)?;
    let files = files(profile)?;
    let dir = files
        .open_private_directory(&profile.join(MARKER), false)
        .map_err(|_| invalid())?;
    let mut options = OpenOptions::new();
    options.read(true).write(true);
    #[cfg(unix)]
    {
        use cap_fs_ext::{FollowSymlinks, OpenOptionsFollowExt};
        options.follow(FollowSymlinks::No);
    }
    #[cfg(windows)]
    {
        use cap_std::fs::OpenOptionsExt;
        options.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = dir
        .open_with(WRITER, &options)
        .map_err(|_| invalid())?
        .into_std();
    writer_file(&file)?;
    file.try_lock()
        .map_err(|_| io::Error::other("the Rust chat profile already has a Host writer"))?;
    writer_file(&file)?;
    validate(&files)?;
    Ok(file)
}

fn writer_file(file: &File) -> io::Result<()> {
    let metadata = file.metadata().map_err(|_| invalid())?;
    if !metadata.is_file() || metadata.len() != 0 {
        return Err(invalid());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.nlink() != 1 {
            return Err(invalid());
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT,
        };
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0
            || info.nNumberOfLinks != 1
            || info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
        {
            return Err(invalid());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bootstrap_inputs_require_settings_authority_and_check_is_read_only() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(home.path().join(super::super::profile::FILE), b"{}").unwrap();
        check_home(home.path(), true).unwrap();
        assert!(!home.path().join(MARKER).exists());
        assert!(prepare_home(home.path(), false).is_err());
        assert!(!home.path().join(MARKER).exists());
        prepare_home(home.path(), true).unwrap();
        assert_eq!(
            std::fs::read(home.path().join(MARKER).join(DESCRIPTOR)).unwrap(),
            READY
        );
    }

    #[test]
    fn plugin_guard_does_not_take_the_active_chat_lease() {
        let home = tempfile::tempdir().unwrap();
        let lease = acquire_chat(home.path(), false).unwrap();
        guard_plugin_management(home.path()).unwrap();
        let error = acquire_chat(home.path(), false).unwrap_err();
        assert_eq!(
            error.to_string(),
            "the Rust chat profile already has a Host writer"
        );
        drop(lease);
        acquire_chat(home.path(), false).unwrap();
    }

    #[test]
    fn incomplete_unknown_and_linked_formats_remain_untouched() {
        for descriptor in [
            b"".as_slice(),
            b"{}",
            b"{\"formatVersion\":2,\"runtime\":\"hydra-native\",\"state\":\"ready\"}",
            b"{\"formatVersion\":1,\"runtime\":\"hydra-native\",\"state\":\"ready\",\"extra\":1}",
        ] {
            let home = tempfile::tempdir().unwrap();
            let marker = home.path().join(MARKER);
            std::fs::create_dir(&marker).unwrap();
            std::fs::write(marker.join(DESCRIPTOR), descriptor).unwrap();
            std::fs::write(marker.join(WRITER), b"").unwrap();
            assert!(acquire_chat(home.path(), true).is_err());
            assert!(guard_plugin_management(home.path()).is_err());
            assert_eq!(std::fs::read(marker.join(DESCRIPTOR)).unwrap(), descriptor);
            assert_eq!(std::fs::read_dir(home.path()).unwrap().count(), 1);
        }
        for target in [DESCRIPTOR, WRITER] {
            let home = tempfile::tempdir().unwrap();
            prepare_home(home.path(), true).unwrap();
            let original = home.path().join(MARKER).join(target);
            let linked = home.path().join("external-sentinel");
            std::fs::hard_link(&original, &linked).unwrap();
            let before = std::fs::read(&linked).unwrap();
            assert!(acquire_chat(home.path(), true).is_err());
            assert!(guard_plugin_management(home.path()).is_err());
            assert_eq!(std::fs::read(linked).unwrap(), before);
        }
    }
}
