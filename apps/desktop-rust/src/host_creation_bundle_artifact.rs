//! Bounded, no-follow capture of a generated bundle through an already-open root.
//!
//! Links are read as text and resolved only against captured nodes. Installation
//! consumes these captured bytes rather than reopening the mutable source tree.
//! Capture performs no writes, code loading, profile mutation or activation.

use super::{creation_bundle_entries, creation_bundle_manifest};
use cap_std::fs::{Dir, Metadata, OpenOptions};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{self, Read},
};

pub(super) const MAX_ENTRIES: usize = 4096;
pub(super) const MAX_DEPTH: usize = 64;
const MAX_FILE: u64 = 32 * 1024 * 1024;
const MAX_TOTAL: u64 = 128 * 1024 * 1024;

#[derive(Clone, PartialEq, Eq)]
pub(super) enum Node {
    Directory,
    File {
        bytes: Vec<u8>,
        executable: bool,
    },
    /// Portable relative text and the kind of its resolved captured target.
    Link {
        target: String,
        directory: bool,
    },
}

pub(super) struct Artifact {
    pub name: String,
    pub version: String,
    pub entries: Vec<creation_bundle_entries::Entry>,
    pub nodes: BTreeMap<String, Node>,
    pub digest: String,
}

impl Artifact {
    /// Read only captured regular bytes after resolving contained captured links.
    pub fn file_bytes(&self, path: &str) -> io::Result<&[u8]> {
        file_bytes(&self.nodes, path)
    }
}

#[derive(Default)]
struct Budget {
    entries: usize,
    bytes: u64,
    paths: BTreeSet<String>,
}

/// Capture every node beneath the supplied capability, then admit metadata and entries.
/// Errors contain no source paths or contents. The caller owns the reserved root handle.
pub(super) fn capture(root: &Dir, reserved_name: &str) -> io::Result<Artifact> {
    check_directory(&root.dir_metadata().map_err(|_| invalid())?)?;
    let mut nodes = BTreeMap::new();
    walk(root, "", 0, &mut Budget::default(), &mut nodes)?;
    let mut links = Vec::new();
    for (path, node) in &nodes {
        if matches!(node, Node::Link { .. }) {
            let resolved = resolve(&nodes, path)?;
            let directory = matches!(nodes.get(&resolved), Some(Node::Directory));
            #[cfg(windows)]
            if matches!(node, Node::Link { directory: original, .. } if *original != directory) {
                return Err(invalid());
            }
            links.push((path.clone(), directory));
        }
    }
    for (path, directory) in links {
        if let Some(Node::Link {
            directory: kind, ..
        }) = nodes.get_mut(&path)
        {
            *kind = directory;
        }
    }
    let manifest = creation_bundle_manifest::validate(
        reserved_name,
        file_bytes(&nodes, "package.json")?,
        file_bytes(&nodes, "cordis.patch.yml")?,
    )
    .map_err(|_| invalid())?;
    let entries = creation_bundle_entries::resolve(&manifest).map_err(|_| invalid())?;
    for entry in &entries {
        file_bytes(&nodes, &entry.target)?;
    }
    let digest = fingerprint(&nodes);
    Ok(Artifact {
        name: manifest.name,
        version: manifest.version,
        entries,
        nodes,
        digest,
    })
}

fn walk(
    directory: &Dir,
    parent: &str,
    depth: usize,
    budget: &mut Budget,
    nodes: &mut BTreeMap<String, Node>,
) -> io::Result<()> {
    let mut names = Vec::new();
    for entry in directory.entries().map_err(|_| invalid())? {
        let entry = entry.map_err(|_| invalid())?;
        let name = entry.file_name().into_string().map_err(|_| invalid())?;
        if !component(&name) {
            return Err(invalid());
        }
        budget.entries += 1;
        if budget.entries > MAX_ENTRIES || depth >= MAX_DEPTH {
            return Err(limit());
        }
        let path = if parent.is_empty() {
            name.clone()
        } else {
            format!("{parent}/{name}")
        };
        if !budget.paths.insert(path.to_lowercase()) {
            return Err(invalid());
        }
        names.push((name, path));
    }
    names.sort();
    for (name, path) in names {
        let metadata = directory.symlink_metadata(&name).map_err(|_| invalid())?;
        let node = if metadata.is_symlink() {
            let target = directory
                .read_link_contents(&name)
                .map_err(|_| invalid())?
                .into_os_string()
                .into_string()
                .map_err(|_| invalid())?;
            #[cfg(windows)]
            let target = target.replace('\\', "/");
            relative(&target)?;
            budget.add(target.len() as u64)?;
            #[cfg(windows)]
            let is_directory = {
                use cap_std::fs::MetadataExt;
                metadata.file_attributes()
                    & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_DIRECTORY
                    != 0
            };
            #[cfg(not(windows))]
            let is_directory = false;
            Node::Link {
                target,
                directory: is_directory,
            }
        } else {
            check_attributes(&metadata)?;
            if metadata.is_dir() {
                let child = open_directory(directory, std::ffi::OsStr::new(&name))
                    .map_err(|_| invalid())?;
                check_directory(&child.dir_metadata().map_err(|_| invalid())?)?;
                nodes.insert(path.clone(), Node::Directory);
                walk(&child, &path, depth + 1, budget, nodes)?;
                continue;
            }
            if !metadata.is_file() {
                return Err(invalid());
            }
            let (bytes, executable) = read_file(directory, &name)?;
            budget.add(bytes.len() as u64)?;
            Node::File { bytes, executable }
        };
        if nodes.insert(path, node).is_some() {
            return Err(invalid());
        }
    }
    Ok(())
}

impl Budget {
    fn add(&mut self, bytes: u64) -> io::Result<()> {
        self.bytes = self.bytes.checked_add(bytes).ok_or_else(limit)?;
        if self.bytes > MAX_TOTAL {
            return Err(limit());
        }
        Ok(())
    }
}

#[cfg(unix)]
pub(super) fn open_directory(parent: &Dir, name: &std::ffi::OsStr) -> io::Result<Dir> {
    use cap_fs_ext::DirExt;
    if !name.to_str().is_some_and(component) {
        return Err(invalid());
    }
    let directory = parent.open_dir_nofollow(name)?;
    check_directory(&directory.dir_metadata()?)?;
    Ok(directory)
}

#[cfg(windows)]
pub(super) fn open_directory(parent: &Dir, name: &std::ffi::OsStr) -> io::Result<Dir> {
    use cap_std::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
    };
    if !name.to_str().is_some_and(component) {
        return Err(invalid());
    }
    let mut options = OpenOptions::new();
    options
        .read(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .share_mode(FILE_SHARE_READ);
    let file = parent.open_with(name, &options)?;
    check_directory(&file.metadata()?)?;
    Ok(Dir::from_std_file(file.into_std()))
}

fn read_file(directory: &Dir, name: &str) -> io::Result<(Vec<u8>, bool)> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use cap_fs_ext::{FollowSymlinks, OpenOptionsFollowExt};
        use cap_std::fs::OpenOptionsExt;
        options.follow(FollowSymlinks::No);
        options.custom_flags(
            (rustix::fs::OFlags::NONBLOCK | rustix::fs::OFlags::NOCTTY).bits() as i32,
        );
    }
    #[cfg(windows)]
    {
        use cap_std::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
        };
        options
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .share_mode(FILE_SHARE_READ);
    }
    let mut file = directory.open_with(name, &options).map_err(|_| invalid())?;
    let before = file.metadata().map_err(|_| invalid())?;
    check_file(&file, &before)?;
    if before.len() > MAX_FILE {
        return Err(limit());
    }
    let mut bytes = Vec::new();
    (&mut file)
        .take(MAX_FILE + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| invalid())?;
    if bytes.len() as u64 > MAX_FILE {
        return Err(limit());
    }
    let after = file.metadata().map_err(|_| invalid())?;
    check_file(&file, &after)?;
    if before.len() != bytes.len() as u64
        || before.len() != after.len()
        || before.modified().map_err(|_| invalid())? != after.modified().map_err(|_| invalid())?
        || executable(&before) != executable(&after)
    {
        return Err(invalid());
    }
    Ok((bytes, executable(&after)))
}

fn check_directory(metadata: &Metadata) -> io::Result<()> {
    check_attributes(metadata)?;
    if !metadata.is_dir() {
        return Err(invalid());
    }
    Ok(())
}

fn check_attributes(metadata: &Metadata) -> io::Result<()> {
    #[cfg(windows)]
    {
        use cap_std::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_ATTRIBUTE_DEVICE, FILE_ATTRIBUTE_REPARSE_POINT,
        };
        if metadata.file_attributes() & (FILE_ATTRIBUTE_DEVICE | FILE_ATTRIBUTE_REPARSE_POINT) != 0
        {
            return Err(invalid());
        }
    }
    let _ = metadata;
    Ok(())
}

fn check_file(file: &cap_std::fs::File, metadata: &Metadata) -> io::Result<()> {
    check_attributes(metadata)?;
    if !metadata.is_file() {
        return Err(invalid());
    }
    #[cfg(unix)]
    {
        use cap_std::fs::MetadataExt;
        if metadata.nlink() != 1 {
            return Err(invalid());
        }
        let _ = file;
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DEVICE,
            FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
        };
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0
            || info.nNumberOfLinks != 1
            || info.dwFileAttributes
                & (FILE_ATTRIBUTE_DEVICE | FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT)
                != 0
        {
            return Err(invalid());
        }
    }
    Ok(())
}

fn executable(metadata: &Metadata) -> bool {
    #[cfg(unix)]
    {
        use cap_std::fs::PermissionsExt;
        metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        let _ = metadata;
        false
    }
}

fn component(value: &str) -> bool {
    if value.is_empty()
        || matches!(value, "." | "..")
        || value.ends_with(['.', ' '])
        || value
            .chars()
            .any(|c| c.is_control() || "<>:\"/\\|?*".contains(c))
    {
        return false;
    }
    let stem = value.split('.').next().unwrap_or("").to_ascii_uppercase();
    !matches!(
        stem.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

fn relative(value: &str) -> io::Result<()> {
    if value.is_empty()
        || value.starts_with('/')
        || value
            .split('/')
            .any(|part| !matches!(part, "" | "." | "..") && !component(part))
    {
        return Err(invalid());
    }
    Ok(())
}

/// Resolve components in filesystem order: a link is expanded before a following `..`.
fn resolve(nodes: &BTreeMap<String, Node>, path: &str) -> io::Result<String> {
    relative(path)?;
    let mut links_left = MAX_DEPTH;
    let path = resolve_parts(
        nodes,
        Vec::new(),
        path,
        &mut BTreeSet::new(),
        &mut links_left,
    )?;
    if path.is_empty() {
        return Err(invalid());
    }
    Ok(path.join("/"))
}

fn resolve_parts(
    nodes: &BTreeMap<String, Node>,
    mut base: Vec<String>,
    path: &str,
    active: &mut BTreeSet<String>,
    links_left: &mut usize,
) -> io::Result<Vec<String>> {
    for part in path.split('/') {
        if !base.is_empty() && !matches!(nodes.get(&base.join("/")), Some(Node::Directory)) {
            return Err(invalid());
        }
        match part {
            "" | "." => {}
            ".." => {
                if base.pop().is_none() {
                    return Err(invalid());
                }
            }
            name => {
                base.push(name.into());
                let key = base.join("/");
                match nodes.get(&key).ok_or_else(invalid)? {
                    Node::Directory | Node::File { .. } => {}
                    Node::Link { target, .. } => {
                        *links_left = links_left.checked_sub(1).ok_or_else(limit)?;
                        if !active.insert(key.clone()) {
                            return Err(invalid());
                        }
                        base.pop();
                        base = resolve_parts(nodes, base, target, active, links_left)?;
                        if base.is_empty() {
                            return Err(invalid());
                        }
                        active.remove(&key);
                    }
                }
            }
        }
    }
    Ok(base)
}

fn file_bytes<'a>(nodes: &'a BTreeMap<String, Node>, path: &str) -> io::Result<&'a [u8]> {
    match nodes.get(&resolve(nodes, path)?) {
        Some(Node::File { bytes, .. }) => Ok(bytes),
        _ => Err(invalid()),
    }
}

fn fingerprint(nodes: &BTreeMap<String, Node>) -> String {
    fn field(digest: &mut Sha256, bytes: &[u8]) {
        digest.update((bytes.len() as u64).to_le_bytes());
        digest.update(bytes);
    }
    let mut digest = Sha256::new();
    digest.update(b"hydra-creation-bundle-artifact-v1\0");
    digest.update((nodes.len() as u64).to_le_bytes());
    for (path, node) in nodes {
        field(&mut digest, path.as_bytes());
        match node {
            Node::Directory => digest.update([0]),
            Node::File { bytes, executable } => {
                digest.update([1, u8::from(*executable)]);
                field(&mut digest, bytes);
            }
            Node::Link { target, directory } => {
                digest.update([2, u8::from(*directory)]);
                field(&mut digest, target.as_bytes());
            }
        }
    }
    digest
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "generated bundle artifact is invalid or changed",
    )
}
fn limit() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "generated bundle exceeds artifact limits",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    const NAME: &str = "@generated/artifact";

    fn fixture() -> (tempfile::TempDir, Dir) {
        let temporary = tempfile::tempdir().unwrap();
        let root = Dir::open_ambient_dir(temporary.path(), cap_std::ambient_authority()).unwrap();
        root.write("package.json", format!(r#"{{"name":"{NAME}","version":"1","dsh":{{"bundle":{{"patch":"./cordis.patch.yml"}}}}}}"#)).unwrap();
        root.write(
            "cordis.patch.yml",
            format!("- insert:\n  - id: '{NAME}:main'\n    name: '{NAME}'\n"),
        )
        .unwrap();
        root.write("index.js", b"export default function () {}\n")
            .unwrap();
        (temporary, root)
    }

    fn link(root: &Dir, target: &str, name: &str, directory: bool) -> bool {
        #[cfg(unix)]
        let result = {
            let _ = directory;
            root.symlink_contents(target, name)
        };
        #[cfg(windows)]
        let result = if directory {
            root.symlink_dir(target, name)
        } else {
            root.symlink_file(target, name)
        };
        match result {
            Ok(()) => true,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::PermissionDenied | io::ErrorKind::Unsupported
                ) =>
            {
                false
            }
            Err(error) => panic!("symlink fixture unavailable: {error}"),
        }
    }

    #[test]
    fn captures_regular_files_and_stable_sorted_timestamp_independent_digest() {
        let (_temporary, root) = fixture();
        root.create_dir("empty").unwrap();
        let first = capture(&root, NAME).unwrap();
        assert_eq!(first.name, NAME);
        assert_eq!(first.version, "1");
        assert_eq!(first.entries.len(), 1);
        assert_eq!(first.entries[0].target, "./index.js");
        assert!(matches!(first.nodes.get("empty"), Some(Node::Directory)));
        assert_eq!(first.digest.len(), 64);
        root.write("index.js", b"export default function () {}\n")
            .unwrap();
        assert_eq!(first.digest, capture(&root, NAME).unwrap().digest);
        root.write("index.js", b"export default function changed() {}\n")
            .unwrap();
        assert_ne!(first.digest, capture(&root, NAME).unwrap().digest);
    }

    #[test]
    fn requires_metadata_and_each_built_target_to_be_captured_regular_files() {
        let (_temporary, root) = fixture();
        root.remove_file("index.js").unwrap();
        assert!(capture(&root, NAME).is_err());
        root.create_dir("index.js").unwrap();
        assert!(capture(&root, NAME).is_err());
        root.remove_dir("index.js").unwrap();
        root.write("index.js", b"export {};").unwrap();
        root.remove_file("package.json").unwrap();
        let error = capture(&root, NAME).err().unwrap();
        assert!(!error.to_string().contains("package.json"));
    }

    #[test]
    fn contains_file_directory_and_metadata_link_chains_without_disk_traversal() {
        let (_temporary, root) = fixture();
        root.create_dir("lib").unwrap();
        root.rename("index.js", &root, "lib/main.js").unwrap();
        if !link(&root, "lib", "alias", true) {
            return;
        }
        assert!(link(&root, "alias/main.js", "next.js", false));
        assert!(link(&root, "next.js", "index.js", false));
        root.rename("package.json", &root, "lib/package.json")
            .unwrap();
        assert!(link(&root, "lib/package.json", "package.json", false));
        let artifact = capture(&root, NAME).unwrap();
        assert!(
            matches!(artifact.nodes.get("alias"), Some(Node::Link { target, directory: true }) if target == "lib")
        );
        assert!(
            matches!(artifact.nodes.get("index.js"), Some(Node::Link { target, directory: false }) if target == "next.js")
        );
        assert!(matches!(
            artifact.nodes.get("lib/main.js"),
            Some(Node::File { .. })
        ));
        assert_eq!(
            resolve(&artifact.nodes, "alias/../index.js").unwrap(),
            "lib/main.js"
        );
    }

    #[test]
    fn rejects_dangling_escaping_absolute_cyclic_and_root_links() {
        for target in ["missing", "../outside", "/outside", ".", "loop"] {
            let (_temporary, root) = fixture();
            if !link(&root, target, "loop", false) {
                return;
            }
            assert!(capture(&root, NAME).is_err());
        }
        let (_temporary, root) = fixture();
        if !link(&root, "second", "first", false) {
            return;
        }
        assert!(link(&root, "first", "second", false));
        assert!(capture(&root, NAME).is_err());
    }

    #[test]
    fn portable_graph_resolution_rejects_foreign_names_and_file_parent_walks() {
        let mut nodes = BTreeMap::new();
        nodes.insert(
            "file.js".into(),
            Node::File {
                bytes: vec![],
                executable: false,
            },
        );
        assert!(resolve(&nodes, "file.js/../file.js").is_err());
        for path in [
            "C:/file.js",
            "C:\\file.js",
            "//foreign/file.js",
            "../file.js",
            "file.js/",
            "NUL",
            "name.",
        ] {
            assert!(resolve(&nodes, path).is_err());
        }
    }

    #[cfg(unix)]
    #[test]
    fn rejects_special_files_and_hardlinks_without_reading_them() {
        let (temporary, root) = fixture();
        let socket =
            std::os::unix::net::UnixListener::bind(temporary.path().join("socket")).unwrap();
        assert!(capture(&root, NAME).is_err());
        drop(socket);
        root.remove_file("socket").unwrap();
        std::fs::hard_link(
            temporary.path().join("index.js"),
            temporary.path().join("other.js"),
        )
        .unwrap();
        assert!(capture(&root, NAME).is_err());
    }
}
