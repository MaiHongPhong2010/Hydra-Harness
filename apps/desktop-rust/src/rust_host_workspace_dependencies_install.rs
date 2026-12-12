//! Prepare a host-owned runtime payload with serialized, recoverable directory replacement.

use super::workspace_dependencies::{
    compatible_manifest, primary_runtime_python_aliases, read_primary_runtime,
    resolve_primary_runtime, workspace_dependency_paths, PrimaryRuntimeManifest,
    WorkspaceDependencies, WorkspaceDependencyError,
};
use cap_std::fs::OpenOptions;
use hydra_desktop_rust::files::WorkspaceFiles;
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    fs, io,
    path::{Component, Path, PathBuf},
};

fn failure(error: io::Error) -> WorkspaceDependencyError {
    WorkspaceDependencyError::preparation_failed(format!(
        "primary runtime: preparation failed: {error}"
    ))
}

fn sibling_name(name: &std::ffi::OsStr, suffix: &str) -> OsString {
    let mut result = name.to_os_string();
    result.push(suffix);
    result
}

fn directory_exists(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_dir() && !filesystem_link(&metadata) => Ok(true),
        Ok(_) => Err(io::Error::other(
            "primary runtime: installation directory must be a real directory",
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

fn filesystem_link(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        metadata.file_attributes()
            & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT
            != 0
    }
    #[cfg(not(windows))]
    {
        metadata.file_type().is_symlink()
    }
}

/// Install an absolute, application-owned payload and return its installed entry points.
/// Calls sharing a destination serialize across processes. A failed copy preserves the previous
/// installation, and an interrupted publish restores its `.previous` directory on the next call.
pub(super) fn install_primary_runtime(
    source: &Path,
    root: &Path,
) -> Result<WorkspaceDependencies, WorkspaceDependencyError> {
    if !source.is_absolute()
        || !root.is_absolute()
        || source
            .components()
            .any(|part| matches!(part, Component::ParentDir))
        || root
            .components()
            .any(|part| matches!(part, Component::ParentDir))
    {
        return Err(WorkspaceDependencyError::invalid_payload(
            "primary runtime: source and root must be absolute paths without parent traversal",
        ));
    }
    let configured_root = root.to_path_buf();
    let manifest = compatible_manifest(source)?;
    let source = source.canonicalize().map_err(failure)?;
    let parent = root.parent().ok_or_else(|| {
        WorkspaceDependencyError::invalid_payload(
            "primary runtime: installation root must have a parent directory",
        )
    })?;
    let name = root.file_name().ok_or_else(|| {
        WorkspaceDependencyError::invalid_payload(
            "primary runtime: installation root must name a directory",
        )
    })?;
    fs::create_dir_all(parent).map_err(failure)?;
    let parent = parent.canonicalize().map_err(failure)?;
    let root = parent.join(name);
    if root.starts_with(&source) || source.starts_with(&root) {
        return Err(WorkspaceDependencyError::invalid_payload(
            "primary runtime: source and installation directories must not overlap",
        ));
    }
    let files = WorkspaceFiles::open(parent.clone()).map_err(failure)?;
    let directory = files
        .open_private_directory(&parent, false)
        .map_err(failure)?;
    let lock_name = sibling_name(name, ".lock");
    let lock_path = parent.join(&lock_name);
    match files.check_empty_file(&lock_path) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let mut options = OpenOptions::new();
            options.read(true).write(true).create_new(true);
            #[cfg(unix)]
            {
                use cap_std::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            match directory.open_with(&lock_name, &options) {
                Ok(file) => drop(file),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(failure(error)),
            }
        }
        Err(error) => return Err(failure(error)),
    }
    files.check_empty_file(&lock_path).map_err(failure)?;
    let lock = directory
        .open_with(&lock_name, OpenOptions::new().read(true).write(true))
        .map_err(failure)?
        .into_std();
    lock.lock().map_err(failure)?;
    files.check_empty_file(&lock_path).map_err(failure)?;

    let previous_name = sibling_name(name, ".previous");
    let previous = parent.join(&previous_name);
    let previous_exists = directory_exists(&previous).map_err(failure)?;
    if previous_exists {
        resolve_primary_runtime(&previous)?;
    }
    if !directory_exists(&root).map_err(failure)? && previous_exists {
        directory
            .rename(&previous_name, &directory, name)
            .map_err(failure)?;
    }
    if directory_exists(&root).map_err(failure)? {
        let installed = read_primary_runtime(&root)?;
        resolve_primary_runtime(&root)?;
        if installed == manifest {
            return Ok(workspace_dependency_paths(&configured_root, &manifest));
        }
    }

    let stage_name = OsString::from(format!(".primary-runtime-{}", uuid::Uuid::new_v4()));
    let stage = parent.join(&stage_name);
    directory.create_dir(&stage_name).map_err(failure)?;
    let result = (|| {
        copy_primary_runtime(&source, &stage, &manifest)?;
        if read_primary_runtime(&stage)? != manifest {
            return Err(WorkspaceDependencyError::invalid_payload(
                "primary runtime: source metadata changed during preparation",
            ));
        }
        resolve_primary_runtime(&stage)?;
        if directory_exists(&previous).map_err(failure)? {
            directory.remove_dir_all(&previous_name).map_err(failure)?;
        }
        let replacing = directory_exists(&root).map_err(failure)?;
        if replacing {
            directory
                .rename(name, &directory, &previous_name)
                .map_err(failure)?;
        }
        if let Err(publish) = directory.rename(&stage_name, &directory, name) {
            if replacing {
                directory.rename(&previous_name, &directory, name).map_err(|rollback| {
                    WorkspaceDependencyError::preparation_failed(format!(
                        "primary runtime: publish failed ({publish}); previous installation remains at {} because restoration failed ({rollback})",
                        previous.display()
                    ))
                })?;
            }
            return Err(failure(publish));
        }
        if replacing {
            directory.remove_dir_all(&previous_name).map_err(failure)?;
        }
        Ok(workspace_dependency_paths(&configured_root, &manifest))
    })();
    match directory.remove_dir_all(&stage_name) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) if result.is_ok() => return Err(failure(error)),
        Err(_) => {
            // Preserve the preparation error when its private staging directory also cannot be removed.
        }
    }
    result
}

fn copy_primary_runtime(
    source: &Path,
    destination: &Path,
    manifest: &PrimaryRuntimeManifest,
) -> Result<(), WorkspaceDependencyError> {
    let aliases = primary_runtime_python_aliases(source, manifest)?;
    copy_directory(
        source,
        destination,
        source,
        destination,
        &aliases,
        &mut BTreeSet::new(),
    )
    .map_err(failure)?;
    for (path, target) in aliases {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, destination.join(path)).map_err(failure)?;
        #[cfg(windows)]
        {
            // Windows payloads have regular python.exe entries, so the validated alias map is empty.
            let _ = (path, target);
            return Err(WorkspaceDependencyError::invalid_payload(
                "primary runtime: unexpected Windows Python alias",
            ));
        }
    }
    Ok(())
}

fn copy_directory(
    source: &Path,
    destination: &Path,
    payload: &Path,
    stage: &Path,
    aliases: &BTreeMap<PathBuf, PathBuf>,
    ancestors: &mut BTreeSet<PathBuf>,
) -> io::Result<()> {
    let canonical = source.canonicalize()?;
    if canonical.starts_with(stage) || !ancestors.insert(canonical.clone()) {
        return Err(io::Error::other(
            "primary runtime: payload has a directory link cycle",
        ));
    }
    let result = (|| {
        for entry in fs::read_dir(source)? {
            let entry = entry?;
            let path = entry.path();
            if aliases.contains_key(path.strip_prefix(payload).expect("payload child path")) {
                continue;
            }
            let target = destination.join(entry.file_name());
            let metadata = fs::metadata(&path)?;
            if metadata.is_dir() {
                fs::create_dir(&target)?;
                copy_directory(&path, &target, payload, stage, aliases, ancestors)?;
                fs::set_permissions(&target, metadata.permissions())?;
            } else if metadata.is_file() {
                fs::copy(&path, &target)?;
            } else {
                return Err(io::Error::other(
                    "primary runtime: payload entries must be files or directories",
                ));
            }
        }
        Ok(())
    })();
    ancestors.remove(&canonical);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn payload(base: &Path, version: &str) -> PathBuf {
        let root = base.join(format!("source-{version}"));
        let platform = if cfg!(windows) {
            "win32"
        } else if cfg!(target_os = "macos") {
            "darwin"
        } else {
            "linux"
        };
        let arch = if cfg!(target_arch = "aarch64") {
            "arm64"
        } else {
            "x64"
        };
        fs::create_dir_all(&root).unwrap();
        fs::write(
            root.join("runtime.json"),
            serde_json::to_vec(&json!({
                "desktopVersion": version, "platform": platform, "arch": arch,
                "python": "3.12.4", "pythonPackages": {"openpyxl": "3.1.5"}
            }))
            .unwrap(),
        )
        .unwrap();
        let manifest = read_primary_runtime(&root).unwrap();
        let paths = workspace_dependency_paths(&root, &manifest);
        fs::create_dir_all(paths.python.parent().unwrap()).unwrap();
        fs::create_dir_all(paths.python_packages).unwrap();
        fs::write(paths.python, b"packaged interpreter").unwrap();
        root
    }

    #[test]
    fn installed_payload_is_independent_reuses_equal_manifest_and_replaces_changed_manifest() {
        let temporary = tempfile::tempdir().unwrap();
        let source = payload(temporary.path(), "1");
        let root = temporary.path().join("home/runtime");
        let first = install_primary_runtime(&source, &root).unwrap();
        assert_eq!(
            first.python,
            workspace_dependency_paths(&root, &read_primary_runtime(&source).unwrap()).python
        );
        fs::write(root.join("user-added.txt"), b"retained until upgrade").unwrap();
        assert_eq!(install_primary_runtime(&source, &root).unwrap(), first);
        assert!(root.join("user-added.txt").is_file());
        fs::remove_dir_all(source).unwrap();
        assert_eq!(fs::read(&first.python).unwrap(), b"packaged interpreter");
        let next = payload(temporary.path(), "2");
        install_primary_runtime(&next, &root).unwrap();
        assert_eq!(read_primary_runtime(&root).unwrap().desktop_version, "2");
        assert!(!root.join("user-added.txt").exists());
        assert!(!temporary.path().join("home/runtime.previous").exists());
    }

    #[test]
    fn incomplete_upgrade_preserves_previous_installation_and_recovery_restores_interrupted_publish(
    ) {
        let temporary = tempfile::tempdir().unwrap();
        let source = payload(temporary.path(), "1");
        let root = temporary.path().join("runtime");
        install_primary_runtime(&source, &root).unwrap();
        let next = payload(temporary.path(), "2");
        let broken = resolve_primary_runtime(&next).unwrap();
        fs::remove_file(broken.python).unwrap();
        assert!(install_primary_runtime(&next, &root).is_err());
        assert_eq!(read_primary_runtime(&root).unwrap().desktop_version, "1");
        fs::rename(&root, temporary.path().join("runtime.previous")).unwrap();
        install_primary_runtime(&source, &root).unwrap();
        assert_eq!(read_primary_runtime(&root).unwrap().desktop_version, "1");
        assert!(fs::read_dir(temporary.path()).unwrap().all(|entry| !entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".primary-runtime-")));
    }

    #[test]
    fn concurrent_installers_publish_one_complete_payload_and_refuse_overlapping_roots() {
        let temporary = tempfile::tempdir().unwrap();
        let source = payload(temporary.path(), "1");
        let root = temporary.path().join("runtime");
        let mut threads = Vec::new();
        for _ in 0..4 {
            let source = source.clone();
            let root = root.clone();
            threads.push(std::thread::spawn(move || {
                install_primary_runtime(&source, &root).unwrap()
            }));
        }
        let installed = threads.pop().unwrap().join().unwrap();
        for thread in threads {
            assert_eq!(thread.join().unwrap(), installed);
        }
        assert!(install_primary_runtime(&source, &source).is_err());
        assert!(install_primary_runtime(&source, &source.join("nested")).is_err());
        assert!(install_primary_runtime(&source, Path::new("relative")).is_err());
    }

    #[test]
    fn unrelated_destination_and_backup_directories_are_preserved() {
        let temporary = tempfile::tempdir().unwrap();
        let source = payload(temporary.path(), "1");
        let root = temporary.path().join("runtime");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("user-data.txt"), b"owned elsewhere").unwrap();
        assert!(install_primary_runtime(&source, &root).is_err());
        assert_eq!(
            fs::read(root.join("user-data.txt")).unwrap(),
            b"owned elsewhere"
        );
        fs::rename(&root, temporary.path().join("runtime.previous")).unwrap();
        assert!(install_primary_runtime(&source, &root).is_err());
        assert!(!root.exists());
        assert_eq!(
            fs::read(temporary.path().join("runtime.previous/user-data.txt")).unwrap(),
            b"owned elsewhere"
        );
    }

    #[cfg(unix)]
    #[test]
    fn copies_relative_interpreter_aliases_and_materializes_other_links() {
        use std::os::unix::fs::symlink;
        let temporary = tempfile::tempdir().unwrap();
        let source = payload(temporary.path(), "1");
        let bin = source.join("dependencies/python/bin");
        fs::rename(bin.join("python3"), bin.join("python3.12")).unwrap();
        symlink("python3.12", bin.join("python")).unwrap();
        symlink("python3.12", bin.join("python3")).unwrap();
        fs::write(source.join("ordinary.txt"), b"materialized").unwrap();
        symlink("ordinary.txt", source.join("ordinary-link.txt")).unwrap();
        let root = temporary.path().join("runtime");
        install_primary_runtime(&source, &root).unwrap();
        assert_eq!(
            fs::read_link(root.join("dependencies/python/bin/python3")).unwrap(),
            Path::new("python3.12")
        );
        assert!(!fs::symlink_metadata(root.join("ordinary-link.txt"))
            .unwrap()
            .file_type()
            .is_symlink());
        fs::remove_dir_all(source).unwrap();
        assert_eq!(
            fs::read(root.join("ordinary-link.txt")).unwrap(),
            b"materialized"
        );
        resolve_primary_runtime(&root).unwrap();
    }
}
