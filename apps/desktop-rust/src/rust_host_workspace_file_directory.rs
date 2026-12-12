//! Bounded directory listings and direct-child change samples inside one Session workspace.

use cap_std::fs::{Dir, Metadata, MetadataExt};
use hydra_desktop_rust::files::WorkspaceFiles;
use serde::Serialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    io,
    path::{Component, Path, PathBuf},
};
use tokio::sync::watch;

#[derive(Debug)]
pub(super) struct Error {
    pub code: &'static str,
    pub message: &'static str,
    pub details: Value,
}

impl Error {
    fn bad_request() -> Self {
        Self {
            code: "gateway/bad-request",
            message: "A nonempty directory path and a positive entry limit are required.",
            details: json!({}),
        }
    }

    fn outside(path: &Path) -> Self {
        Self {
            code: "workspace-file/outside-workspace",
            message: "The directory is outside the Session workspace.",
            details: json!({"path":path}),
        }
    }

    fn read(path: &Path, error: io::Error) -> Self {
        match error.kind() {
            io::ErrorKind::NotFound => Self {
                code: "workspace-file/not-found",
                message: "The directory does not exist.",
                details: json!({"path":path}),
            },
            io::ErrorKind::NotADirectory => Self {
                code: "workspace-file/not-directory",
                message: "The path is not a directory.",
                details: json!({"path":path,"kind":"file"}),
            },
            _ => Self {
                code: "workspace-file/access-denied",
                message: "The directory cannot be inspected within the Session workspace.",
                details: json!({"path":path}),
            },
        }
    }
}

#[derive(Debug, Serialize)]
pub(super) struct Entry {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
}

#[derive(Debug, Serialize)]
pub(super) struct Listing {
    pub path: String,
    pub entries: Vec<Entry>,
    pub truncated: bool,
}

#[derive(Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Sample {
    pub absolute_path: PathBuf,
    pub version: String,
}

/// Resolve the root itself or a child path without accepting parent traversal or another workspace.
pub(super) fn target(files: &WorkspaceFiles, argument: &str) -> Result<PathBuf, Error> {
    if argument.trim().is_empty() || argument.len() > 4096 || argument.contains('\0') {
        return Err(Error::bad_request());
    }
    let requested = Path::new(argument);
    let relative = if requested.is_absolute() {
        requested
            .strip_prefix(&files.root)
            .map_err(|_| Error::outside(requested))?
    } else {
        requested
    };
    let mut path = files.root.clone();
    for part in relative.components() {
        match part {
            Component::Normal(name) => path.push(name),
            Component::CurDir => {}
            _ => return Err(Error::outside(requested)),
        }
    }
    Ok(path)
}

fn cancellation(cancel: &watch::Receiver<bool>) -> Result<(), Error> {
    if *cancel.borrow() {
        Err(Error {
            code: "workspace-file/cancelled",
            message: "The directory operation was cancelled.",
            details: json!({}),
        })
    } else {
        Ok(())
    }
}

fn directory(files: &WorkspaceFiles, path: &Path) -> Result<Dir, Error> {
    if path.strip_prefix(&files.root).is_err()
        || path.strip_prefix(&files.root).is_ok_and(|relative| {
            relative
                .components()
                .any(|part| !matches!(part, Component::Normal(_)))
        })
    {
        return Err(Error::outside(path));
    }
    files
        .open_private_directory(path, false)
        .map_err(|error| Error::read(path, error))
}

fn kind(metadata: &Metadata) -> &'static str {
    #[cfg(windows)]
    let linked = metadata.file_attributes()
        & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT
        != 0;
    #[cfg(unix)]
    let linked = metadata.file_type().is_symlink();
    if linked {
        "other"
    } else if metadata.is_dir() {
        "directory"
    } else if metadata.is_file() {
        "file"
    } else {
        "other"
    }
}

/// Keep only the first `max_entries` names while inspecting the directory through its pinned handle.
pub(super) fn list(
    files: &WorkspaceFiles,
    path: &Path,
    max_entries: usize,
    cancel: &watch::Receiver<bool>,
) -> Result<Listing, Error> {
    if max_entries == 0 {
        return Err(Error::bad_request());
    }
    cancellation(cancel)?;
    let directory = directory(files, path)?;
    let mut entries = BTreeMap::new();
    let mut count = 0_usize;
    for entry in directory
        .entries()
        .map_err(|error| Error::read(path, error))?
    {
        cancellation(cancel)?;
        let entry = entry.map_err(|error| Error::read(path, error))?;
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let metadata = match directory.symlink_metadata(&name) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(Error::read(path, error)),
        };
        count = count.saturating_add(1);
        let kind = kind(&metadata);
        let key = (name.to_lowercase(), name.clone());
        entries.insert(
            key,
            Entry {
                name,
                kind,
                size: (kind == "file").then(|| metadata.len()),
            },
        );
        if entries.len() > max_entries {
            entries.pop_last();
        }
    }
    cancellation(cancel)?;
    let relative = path
        .strip_prefix(&files.root)
        .map_err(|_| Error::outside(path))?;
    let path = relative
        .components()
        .map(|part| part.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/");
    Ok(Listing {
        path,
        entries: entries.into_values().collect(),
        truncated: count > max_entries,
    })
}

#[cfg(unix)]
fn identity(metadata: &Metadata, hash: &mut Sha256) {
    hash.update(metadata.dev().to_le_bytes());
    hash.update(metadata.ino().to_le_bytes());
    hash.update(metadata.mode().to_le_bytes());
}

#[cfg(windows)]
fn identity(metadata: &Metadata, hash: &mut Sha256) {
    hash.update(metadata.creation_time().to_le_bytes());
    hash.update(metadata.file_attributes().to_le_bytes());
}

fn changed_metadata(metadata: &Metadata, hash: &mut Sha256) {
    identity(metadata, hash);
    hash.update(metadata.len().to_le_bytes());
    #[cfg(unix)]
    {
        hash.update(metadata.mtime().to_le_bytes());
        hash.update(metadata.mtime_nsec().to_le_bytes());
        hash.update(metadata.ctime().to_le_bytes());
        hash.update(metadata.ctime_nsec().to_le_bytes());
    }
    #[cfg(windows)]
    hash.update(metadata.last_write_time().to_le_bytes());
}

#[cfg(unix)]
fn directory_identity(directory: &Dir) -> io::Result<Vec<u8>> {
    let metadata = directory.dir_metadata()?;
    Ok([metadata.dev().to_le_bytes(), metadata.ino().to_le_bytes()].concat())
}

#[cfg(windows)]
fn directory_identity(directory: &Dir) -> io::Result<Vec<u8>> {
    use std::{mem::size_of, os::windows::io::AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::{
        FileIdInfo, GetFileInformationByHandleEx, FILE_ID_INFO,
    };
    let mut info = FILE_ID_INFO::default();
    let result = unsafe {
        GetFileInformationByHandleEx(
            directory.as_raw_handle(),
            FileIdInfo,
            (&mut info as *mut FILE_ID_INFO).cast(),
            size_of::<FILE_ID_INFO>() as u32,
        )
    };
    if result == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok([
        info.VolumeSerialNumber.to_le_bytes().as_slice(),
        &info.FileId.Identifier,
    ]
    .concat())
}

/// Sample all direct children with constant retained memory. Nested contents are not inspected.
pub(super) fn sample(
    files: &WorkspaceFiles,
    path: &Path,
    cancel: &watch::Receiver<bool>,
) -> Result<Sample, Error> {
    cancellation(cancel)?;
    let directory = directory(files, path)?;
    let before = directory_identity(&directory).map_err(|error| Error::read(path, error))?;
    let mut combined = [0_u8; 32];
    let mut count = 0_u64;
    for entry in directory
        .entries()
        .map_err(|error| Error::read(path, error))?
    {
        cancellation(cancel)?;
        let entry = entry.map_err(|error| Error::read(path, error))?;
        let name = entry.file_name();
        let metadata = match directory.symlink_metadata(&name) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(Error::read(path, error)),
        };
        let mut hash = Sha256::new();
        hash.update(name.as_encoded_bytes());
        hash.update([0]);
        let kind = kind(&metadata);
        hash.update(kind.as_bytes());
        if kind == "directory" {
            identity(&metadata, &mut hash);
        } else {
            changed_metadata(&metadata, &mut hash);
        }
        let digest = hash.finalize();
        for (output, byte) in combined.iter_mut().zip(digest.iter()) {
            *output ^= byte;
        }
        count = count.saturating_add(1);
    }
    cancellation(cancel)?;
    let current = files
        .open_private_directory(path, false)
        .map_err(|error| Error::read(path, error))?;
    if before != directory_identity(&current).map_err(|error| Error::read(path, error))? {
        return Err(Error {
            code: "workspace-file/source-changed",
            message: "The directory changed while it was being inspected.",
            details: json!({"path":path}),
        });
    }
    let mut hash = Sha256::new();
    hash.update(before);
    hash.update(count.to_le_bytes());
    hash.update(combined);
    changed_metadata(
        &directory
            .dir_metadata()
            .map_err(|error| Error::read(path, error))?,
        &mut hash,
    );
    let version = hash
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Ok(Sample {
        absolute_path: path.to_owned(),
        version,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn root_and_child_listings_use_one_stable_name_order_and_entry_cap() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join("beta")).unwrap();
        fs::write(root.path().join("B.txt"), b"BB").unwrap();
        fs::write(root.path().join("a.txt"), b"a").unwrap();
        let files = WorkspaceFiles::open(root.path().to_owned()).unwrap();
        let (_sender, cancel) = watch::channel(false);
        let listed = list(&files, root.path(), 2, &cancel).unwrap();
        assert_eq!(
            json!(listed),
            json!({"path":"","entries":[
            {"name":"a.txt","type":"file","size":1},
            {"name":"B.txt","type":"file","size":2}
        ],"truncated":true})
        );
        let child = target(&files, "beta").unwrap();
        assert_eq!(list(&files, &child, 2, &cancel).unwrap().path, "beta");
        for denied in ["", "../outside", "beta/../a.txt", "\0"] {
            assert!(target(&files, denied).is_err());
        }
        assert_eq!(target(&files, ".").unwrap(), root.path());
        assert!(list(&files, root.path(), 0, &cancel).is_err());
    }

    #[test]
    fn samples_notice_direct_changes_and_preserve_nested_changes_as_out_of_scope() {
        let root = tempfile::tempdir().unwrap();
        let nested = root.path().join("nested");
        fs::create_dir(&nested).unwrap();
        fs::write(root.path().join("direct.txt"), b"a").unwrap();
        let files = WorkspaceFiles::open(root.path().to_owned()).unwrap();
        let (_sender, cancel) = watch::channel(false);
        let before = sample(&files, root.path(), &cancel).unwrap();
        fs::write(nested.join("inside.txt"), b"nested").unwrap();
        assert_eq!(sample(&files, root.path(), &cancel).unwrap(), before);
        fs::write(root.path().join("direct.txt"), b"larger").unwrap();
        let edited = sample(&files, root.path(), &cancel).unwrap();
        assert_ne!(edited, before);
        fs::rename(
            root.path().join("direct.txt"),
            root.path().join("renamed.txt"),
        )
        .unwrap();
        assert_ne!(sample(&files, root.path(), &cancel).unwrap(), edited);
    }

    #[test]
    fn deleted_targets_recover_with_a_new_identity_and_cancellation_stops_enumeration() {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("watched");
        fs::create_dir(&directory).unwrap();
        let files = WorkspaceFiles::open(root.path().to_owned()).unwrap();
        let (sender, cancel) = watch::channel(false);
        let before = sample(&files, &directory, &cancel).unwrap();
        fs::rename(&directory, root.path().join("old")).unwrap();
        assert_eq!(
            sample(&files, &directory, &cancel).unwrap_err().code,
            "workspace-file/not-found"
        );
        fs::create_dir(&directory).unwrap();
        assert_ne!(sample(&files, &directory, &cancel).unwrap(), before);
        sender.send_replace(true);
        assert_eq!(
            list(&files, &directory, 10, &cancel).unwrap_err().code,
            "workspace-file/cancelled"
        );
    }

    #[cfg(unix)]
    #[test]
    fn links_are_listed_as_other_and_never_followed_as_directory_targets() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), root.path().join("linked")).unwrap();
        let files = WorkspaceFiles::open(root.path().to_owned()).unwrap();
        let (_sender, cancel) = watch::channel(false);
        let listed = list(&files, root.path(), 10, &cancel).unwrap();
        assert_eq!(listed.entries[0].kind, "other");
        assert!(list(&files, &root.path().join("linked"), 10, &cancel).is_err());
    }
}
