//! Confined file operations for the desktop workspace editor.
#[cfg(unix)]
use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt, OpenOptionsSyncExt};
use cap_std::fs::{Dir, File, Metadata};
#[cfg(unix)]
use cap_std::{ambient_authority, fs::{MetadataExt, OpenOptions, Permissions, PermissionsExt}};
#[cfg(unix)]
use cap_tempfile::TempFile;
#[cfg(unix)]
use rustix::fs::{renameat_with, RenameFlags};
use serde::Serialize;
use std::{
    ffi::{OsStr, OsString},
    io::{self, Read},
    path::{Component, Path, PathBuf},
};
#[cfg(unix)]
use std::io::Write;

#[cfg(windows)]
mod windows;
#[cfg(all(windows, feature = "rust-host"))]
mod plugin_tree;
#[cfg(all(windows, feature = "rust-host"))]
pub use plugin_tree::PluginTree;

pub const MAX_TEXT_BYTES: usize = 1_000_000;
const MAX_SEARCH_RESULTS: usize = 200;

pub struct WorkspaceFiles {
    pub root: PathBuf,
    dir: Dir,
}

#[derive(Serialize)]
pub struct Entry {
    name: String,
    pub path: PathBuf,
    pub directory: bool,
}

#[derive(Serialize)]
pub struct Text {
    pub path: PathBuf,
    pub content: String,
    pub version: String,
}

#[derive(Serialize)]
pub struct Saved {
    path: PathBuf,
    pub version: String,
}

pub struct FileSnapshot {
    pub bytes: Vec<u8>,
    pub version: String,
    pub executable: bool,
}

/// Metadata from one confined regular-file handle, without reading its content.
pub struct FileMetadata {
    pub bytes: u64,
    pub version: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Relocated {
    old_path: PathBuf,
    #[serde(flatten)]
    entry: Entry,
    #[serde(skip_serializing_if = "Option::is_none")]
    version: Option<RelocatedVersion>,
}

#[derive(Serialize)]
struct RelocatedVersion {
    before: String,
    after: String,
}

struct OpenedText {
    text: Text,
    bom: bool,
    crlf: bool,
}

impl WorkspaceFiles {
    pub fn open(root: PathBuf) -> io::Result<Self> {
        #[cfg(unix)]
        let relative = root.strip_prefix("/").map_err(|_| invalid("workspace path is invalid"))?;
        #[cfg(unix)]
        let filesystem = Dir::open_ambient_dir("/", ambient_authority())?;
        #[cfg(windows)]
        let (volume, relative) = windows::split_root(&root)?;
        #[cfg(windows)]
        let filesystem = windows::open_volume(&volume)?;
        let dir = open_directory(&filesystem, relative)?;
        Ok(Self { root, dir })
    }

    fn relative<'a>(&self, path: &'a Path) -> io::Result<&'a Path> {
        path.strip_prefix(&self.root)
            .map_err(|_| denied("path is outside the workspace"))
    }

    fn parent<'a>(&self, path: &'a Path) -> io::Result<(Dir, &'a OsStr)> {
        let relative = self.relative(path)?;
        let (Some(parent), Some(Component::Normal(name))) = (relative.parent(), relative.components().next_back()) else {
            return Err(denied("cannot change the workspace root"));
        };
        Ok((open_directory(&self.dir, parent)?, name))
    }

    pub fn list(&self, path: &Path) -> io::Result<Vec<Entry>> {
        let dir = open_directory(&self.dir, self.relative(path)?)?;
        let mut entries = Vec::new();
        for child in children(&dir)? {
            let (name, directory) = child?;
            let Some(name) = name.to_str() else { continue };
            entries.push(Entry { name: name.into(), path: path.join(name), directory });
        }
        entries.sort_by(|a, b| b.directory.cmp(&a.directory).then_with(|| name_order(&a.name, &b.name)));
        Ok(entries)
    }

    pub fn search(&self, query: &str) -> io::Result<Vec<Entry>> {
        if query.encode_utf16().count() > 256 {
            return Err(invalid("file search is invalid"));
        }
        let needle = query.trim().to_lowercase().replace('\\', "/");
        let mut matches = Vec::new();
        if needle.is_empty() {
            return Ok(matches);
        }
        let mut pending = vec![PathBuf::new()];
        while let Some(relative) = pending.pop() {
            let entries = match open_directory(&self.dir, &relative).and_then(|dir| children(&dir)) {
                Ok(entries) => entries,
                Err(error) if !relative.as_os_str().is_empty() &&
                    matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied | io::ErrorKind::NotADirectory) => continue,
                Err(error) => return Err(error),
            };
            for child in entries {
                let (name, directory) = child?;
                let Some(name) = name.to_str() else { continue };
                let path = relative.join(name);
                if directory {
                    if !matches!(name, ".git" | "node_modules") { pending.push(path); }
                } else {
                    let name = path.to_str().expect("all components are UTF-8").replace('\\', "/");
                    if name.to_lowercase().contains(&needle) {
                        matches.push(Entry { name, path: self.root.join(path), directory: false });
                        if matches.len() == MAX_SEARCH_RESULTS {
                            break;
                        }
                    }
                }
            }
            if matches.len() == MAX_SEARCH_RESULTS {
                break;
            }
        }
        matches.sort_by(|a, b| name_order(&a.name, &b.name));
        Ok(matches)
    }

    pub fn read(&self, path: &Path) -> io::Result<Text> {
        let (parent, name) = self.parent(path)?;
        Ok(read_text(&parent, name, path, false)?.text)
    }

    /// Read a workspace text file through a handle that also excludes hard links.
    #[cfg(feature = "rust-host")]
    pub fn read_confined(&self, path: &Path) -> io::Result<Text> {
        let (parent, name) = self.parent(path)?;
        Ok(read_text(&parent, name, path, true)?.text)
    }

    /// Read raw bytes and the version from the same confined file handle.
    #[cfg(feature = "rust-host")]
    pub fn snapshot(&self, path: &Path, limit: usize) -> io::Result<Option<FileSnapshot>> {
        match self.parent(path).and_then(|(parent, name)| read_bytes(&parent, name, true, limit)) {
            Ok(snapshot) => Ok(Some(snapshot)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Check an empty regular, single-link file without reading byte ranges held by OS locks.
    #[cfg(feature = "rust-host")]
    pub fn check_empty_file(&self, path: &Path) -> io::Result<()> {
        let (parent, name) = self.parent(path)?;
        let (_, metadata) = checked_read(&parent, name, true)?;
        if metadata.len() != 0 {
            return Err(invalid("control file must be empty"));
        }
        Ok(())
    }

    /// Read at most `limit` bytes from a regular, single-link file.
    #[cfg(feature = "rust-host")]
    pub fn read_confined_prefix(&self, path: &Path, limit: usize) -> io::Result<Vec<u8>> {
        let (parent, name) = self.parent(path)?;
        let (file, metadata) = checked_read(&parent, name, true)?;
        let stamp = open_version(&file, &metadata)?;
        let mut reader = file.take(limit as u64);
        let mut prefix = Vec::new();
        reader.read_to_end(&mut prefix)?;
        if stamp != open_version(reader.get_ref(), &reader.get_ref().metadata()?)? {
            return Err(io::Error::other("file changed while it was being read"));
        }
        Ok(prefix)
    }

    /// Open a regular, single-link file through the workspace's confined directory handles.
    /// The caller owns streaming, content verification and cancellation after opening.
    #[cfg(feature = "rust-host")]
    pub fn open_confined(&self, path: &Path) -> io::Result<File> {
        let (parent, name) = self.parent(path)?;
        checked_read(&parent, name, true).map(|(file, _)| file)
    }

    /// Return a version and size from a handle opened by `open_confined`.
    /// Streaming readers compare the same handle before and after their bounded read.
    #[cfg(feature = "rust-host")]
    pub fn metadata_from_handle(file: &File) -> io::Result<FileMetadata> {
        let metadata = file.metadata()?;
        Ok(FileMetadata { bytes: metadata.len(), version: open_version(file, &metadata)? })
    }

    /// Stat through the same no-link, single-link file boundary used by workspace reads.
    #[cfg(feature = "rust-host")]
    pub fn stat_confined(&self, path: &Path) -> io::Result<FileMetadata> {
        let (parent, name) = self.parent(path)?;
        if !entry_metadata(&parent, name)?.is_file() {
            return Err(invalid("path is not a file"));
        }
        let (file, metadata) = checked_read(&parent, name, true)?;
        Ok(FileMetadata { bytes: metadata.len(), version: open_version(&file, &metadata)? })
    }

    /// Open a directory without following links, optionally creating its last component.
    #[cfg(feature = "rust-host")]
    pub fn open_private_directory(&self, path: &Path, create: bool) -> io::Result<Dir> {
        match open_directory(&self.dir, self.relative(path)?) {
            Err(error) if create && error.kind() == io::ErrorKind::NotFound => {
                let (parent, name) = self.parent(path)?;
                #[cfg(unix)]
                let options = {
                    use cap_std::fs::DirBuilderExt;
                    let mut options = cap_std::fs::DirBuilder::new();
                    options.mode(0o700);
                    options
                };
                #[cfg(windows)]
                let options = cap_std::fs::DirBuilder::new();
                match parent.create_dir_with(name, &options) {
                    Ok(()) => {}
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                    Err(error) => return Err(error),
                }
                open_directory(&parent, Path::new(name))
            }
            result => result,
        }
    }

    /// Publish a complete new text file without replacing an existing path.
    #[cfg(feature = "rust-host")]
    pub fn create_text(&self, path: &Path, text: &str) -> io::Result<Text> {
        validate_text(text)?;
        let (parent, name) = self.parent(path)?;
        write_new(&parent, name, text.as_bytes())?;
        let saved = read_bytes(&parent, name, true, MAX_TEXT_BYTES)?;
        if saved.bytes != text.as_bytes() {
            return Err(io::Error::other("file changed immediately after it was created"));
        }
        Ok(Text { path: path.into(), content: normalize_lines(text), version: saved.version })
    }

    /// Restore raw bytes to the checked version, or remove the checked agent-created file.
    #[cfg(feature = "rust-host")]
    pub fn restore(&self, path: &Path, version: Option<&str>, before: Option<&[u8]>) -> io::Result<()> {
        let (parent, name) = self.parent(path)?;
        match (version, before) {
            (None, Some(bytes)) => write_new(&parent, name, bytes),
            (Some(version), Some(bytes)) => replace_bytes(&parent, name, bytes, version, true),
            (Some(version), None) => {
                #[cfg(windows)]
                return windows::delete_versioned(&parent, name, version);
                #[cfg(unix)]
                {
                    if open_versioned(&parent, name, version)?.nlink() != 1 {
                        return Err(denied("workspace tools require a file with one link"));
                    }
                    parent.remove_file(name)?;
                    parent.open(".")?.sync_all()
                }
            }
            (None, None) => Err(invalid("review has no version to restore")),
        }
    }

    pub fn create(&self, path: &Path, name: &str, directory: bool) -> io::Result<Entry> {
        validate_name(name)?;
        let parent = open_directory(&self.dir, self.relative(path)?)?;
        #[cfg(windows)]
        windows::create(&parent, OsStr::new(name), directory)?;
        #[cfg(unix)]
        if directory {
            parent.create_dir(name)?;
        } else {
            parent.open_with(name, OpenOptions::new().write(true).create_new(true))?;
        }
        Ok(Entry { name: name.into(), path: path.join(name), directory })
    }

    pub fn rename(&self, path: &Path, name: &str) -> io::Result<Relocated> {
        validate_name(name)?;
        let (parent, source) = self.parent(path)?;
        relocate(&parent, source, path, &parent, Path::new(name).as_os_str(), &path.with_file_name(name))
    }

    pub fn move_entry(&self, path: &Path, destination: &Path) -> io::Result<Relocated> {
        let (parent, name) = self.parent(path)?;
        let target = open_directory(&self.dir, self.relative(destination)?)?;
        if destination.starts_with(path) {
            return Err(invalid("cannot move a folder into itself"));
        }
        relocate(&parent, name, path, &target, name, &destination.join(name))
    }

    pub fn delete(&self, path: &Path) -> io::Result<()> {
        let (parent, name) = self.parent(path)?;
        #[cfg(windows)]
        return windows::delete(&parent, name);
        #[cfg(unix)]
        {
            let kind = entry_metadata(&parent, name)?.file_type();
            if kind.is_dir() { parent.remove_dir_all(name) } else { parent.remove_file(name) }
        }
    }

    pub fn save(&self, path: &Path, content: &str, expected: &str) -> io::Result<Saved> {
        self.save_text(path, content, expected, false)
    }

    /// Replace a versioned workspace file while excluding hard links.
    #[cfg(feature = "rust-host")]
    pub fn save_confined(&self, path: &Path, content: &str, expected: &str) -> io::Result<Saved> {
        self.save_text(path, content, expected, true)
    }

    fn save_text(&self, path: &Path, content: &str, expected: &str, confined: bool) -> io::Result<Saved> {
        validate_text(content)?;
        if expected.is_empty() || expected.len() > 256 {
            return Err(invalid("file save is invalid"));
        }
        let (parent, name) = self.parent(path)?;
        let current = read_text(&parent, name, path, confined)?;
        if current.text.version != expected {
            return Err(io::Error::other("file changed since it was opened"));
        }
        let normalized = normalize_lines(content);
        let mut bytes = Vec::new();
        if current.bom {
            bytes.extend_from_slice(b"\xef\xbb\xbf");
        }
        if current.crlf {
            bytes.extend_from_slice(normalized.replace('\n', "\r\n").as_bytes());
        } else {
            bytes.extend_from_slice(normalized.as_bytes());
        }
        if bytes.len() > MAX_TEXT_BYTES {
            return Err(invalid("file is larger than 1 MB"));
        }
        replace_bytes(&parent, name, &bytes, expected, confined)?;
        let saved = read_bytes(&parent, name, confined, MAX_TEXT_BYTES)?;
        if saved.bytes != bytes {
            return Err(io::Error::other("file changed immediately after it was saved"));
        }
        Ok(Saved { path: path.into(), version: saved.version })
    }

    /// Validate before handing the path to the desktop's file manager.
    pub fn check_system_path(&self, path: &Path) -> io::Result<()> {
        if path == self.root {
            return Ok(());
        }
        let (parent, name) = self.parent(path)?;
        entry_metadata(&parent, name)?;
        Ok(())
    }
}

#[cfg(feature = "rust-host")]
fn write_new(parent: &Dir, name: &OsStr, bytes: &[u8]) -> io::Result<()> {
    #[cfg(windows)]
    return windows::write_text(parent, name, bytes, None, true);
    #[cfg(unix)]
    {
        use cap_std::fs::OpenOptionsExt;
        validate_name(name.to_str().ok_or_else(|| invalid("file name is not UTF-8"))?)?;
        let staging = format!(".hydra-save-{}", uuid::Uuid::new_v4());
        let mut file = parent.open_with(&staging,
            OpenOptions::new().write(true).create_new(true).mode(0o600))?;
        let publish = file.write_all(bytes).and_then(|()| file.sync_all())
            .and_then(|()| renameat_with(parent, &staging, parent, name, RenameFlags::NOREPLACE).map_err(Into::into));
        if publish.is_err() {
            let _ = parent.remove_file(&staging);
        }
        publish?;
        parent.open(".")?.sync_all()
    }
}

#[cfg(unix)]
fn open_versioned(parent: &Dir, name: &OsStr, expected: &str) -> io::Result<Metadata> {
    let metadata = open_read(parent, name)?.metadata()?;
    if version(&metadata) != expected {
        return Err(io::Error::other("file changed since it was opened"));
    }
    Ok(metadata)
}

fn replace_bytes(parent: &Dir, name: &OsStr, bytes: &[u8], expected: &str, confined: bool) -> io::Result<()> {
    #[cfg(windows)]
    return windows::write_text(parent, name, bytes, Some(expected), confined);
    #[cfg(unix)]
    {
        let current = open_versioned(parent, name, expected)?;
        if confined && current.nlink() != 1 {
            return Err(denied("workspace tools require a file with one link"));
        }
        let mut temporary = TempFile::new(parent)?;
        temporary.as_file().set_permissions(Permissions::from_mode(0o600))?;
        temporary.write_all(bytes)?;
        temporary.as_file().set_permissions(Permissions::from_mode(current.mode() & 0o777))?;
        temporary.as_file().sync_all()?;
        open_versioned(parent, name, expected)?;
        temporary.replace(name)?;
        parent.open(".")?.sync_all()
    }
}

fn open_directory(start: &Dir, path: &Path) -> io::Result<Dir> {
    let mut dir = start.try_clone()?;
    for part in path.components() {
        let Component::Normal(name) = part else { return Err(denied("path is outside the workspace")) };
        #[cfg(unix)]
        {
            dir = dir.open_dir_nofollow(name)?;
        }
        #[cfg(windows)]
        {
            dir = windows::open_dir(&dir, name)?;
        }
    }
    Ok(dir)
}

fn children(parent: &Dir) -> io::Result<impl Iterator<Item = io::Result<(OsString, bool)>> + use<>> {
    #[cfg(windows)]
    return Ok(windows::children(parent)?.into_iter().map(Ok));
    #[cfg(unix)]
    Ok(parent.entries()?.filter_map(|child| {
        let entry = child.and_then(|entry| Ok((entry.file_name(), entry.file_type()?)));
        match entry {
            Ok((name, kind)) if kind.is_dir() || kind.is_file() => Some(Ok((name, kind.is_dir()))),
            Ok(_) => None,
            Err(error) => Some(Err(error)),
        }
    }))
}

fn entry_metadata(parent: &Dir, name: &OsStr) -> io::Result<Metadata> {
    #[cfg(windows)]
    return windows::entry_metadata(parent, name);
    #[cfg(unix)]
    {
        let metadata = parent.symlink_metadata(name)?;
        if !metadata.is_file() && !metadata.is_dir() {
            return Err(denied("path is not a regular file or directory"));
        }
        Ok(metadata)
    }
}

#[cfg(unix)]
fn open_read(parent: &Dir, name: &OsStr) -> io::Result<File> {
    if !entry_metadata(parent, name)?.is_file() {
        return Err(invalid("path is not a file"));
    }
    let mut options = OpenOptions::new();
    options.read(true).nonblock(true).follow(FollowSymlinks::No);
    parent.open_with(name, &options)
}

fn checked_read(parent: &Dir, name: &OsStr, confined: bool) -> io::Result<(File, Metadata)> {
    #[cfg(unix)]
    let file = open_read(parent, name)?;
    #[cfg(windows)]
    let file = windows::read_file(parent, name)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(invalid("path is not a file"));
    }
    if confined {
        #[cfg(unix)]
        let links = metadata.nlink();
        #[cfg(windows)]
        let links = windows::links(&file)? as u64;
        if links != 1 {
            return Err(denied("workspace tools require a file with one link"));
        }
    }
    Ok((file, metadata))
}

fn read_bytes(parent: &Dir, name: &OsStr, confined: bool, limit: usize) -> io::Result<FileSnapshot> {
    let (file, metadata) = checked_read(parent, name, confined)?;
    if metadata.len() > limit as u64 {
        return Err(invalid("file exceeds the configured size limit"));
    }
    let stamp = open_version(&file, &metadata)?;
    let mut bytes = Vec::new();
    let mut reader = file.take(limit.saturating_add(1) as u64);
    reader.read_to_end(&mut bytes)?;
    if stamp != open_version(reader.get_ref(), &reader.get_ref().metadata()?)? {
        return Err(io::Error::other("file changed while it was being read"));
    }
    if bytes.len() > limit {
        return Err(invalid("file exceeds the configured size limit"));
    }
    #[cfg(unix)]
    let executable = metadata.mode() & 0o111 != 0;
    #[cfg(windows)]
    let executable = false;
    Ok(FileSnapshot { bytes, version: stamp, executable })
}

fn read_text(parent: &Dir, name: &OsStr, path: &Path, confined: bool) -> io::Result<OpenedText> {
    let FileSnapshot { bytes, version, .. } = read_bytes(parent, name, confined, MAX_TEXT_BYTES)?;
    let bom = bytes.starts_with(b"\xef\xbb\xbf");
    let decoded = std::str::from_utf8(if bom { &bytes[3..] } else { &bytes })
        .map_err(|_| invalid("binary files are not editable"))?;
    validate_text(decoded)?;
    let crlf_count = decoded.matches("\r\n").count();
    let crlf = crlf_count > decoded.matches('\n').count() - crlf_count;
    Ok(OpenedText {
        text: Text { path: path.into(), content: normalize_lines(decoded), version },
        bom,
        crlf,
    })
}

fn relocate(from: &Dir, source: &OsStr, old_path: &Path, to: &Dir, dest: &OsStr, path: &Path) -> io::Result<Relocated> {
    let name = dest.to_str().ok_or_else(|| invalid("file name is not UTF-8"))?;
    #[cfg(unix)]
    let operation = relocate_unix(from, source, to, dest);
    #[cfg(windows)]
    let operation = windows::relocate(from, source, to, dest);
    let (directory, retained_version) = operation.map_err(|error| {
        if error.kind() == io::ErrorKind::AlreadyExists {
            io::Error::new(io::ErrorKind::AlreadyExists, "a file or folder with this name already exists")
        } else {
            error
        }
    })?;
    Ok(Relocated {
        old_path: old_path.into(),
        entry: Entry { name: name.into(), path: path.into(), directory },
        version: retained_version,
    })
}

#[cfg(unix)]
fn relocate_unix(from: &Dir, source: &OsStr, to: &Dir, dest: &OsStr) -> io::Result<(bool, Option<RelocatedVersion>)> {
    let before = entry_metadata(from, source)?;
    renameat_with(from, source, to, dest, RenameFlags::NOREPLACE)?;
    let after = entry_metadata(to, dest)?;
    let stamp = (before.is_file() && identity(&before) == identity(&after))
        .then(|| RelocatedVersion { before: version(&before), after: version(&after) });
    Ok((after.is_dir(), stamp))
}

#[cfg(unix)]
fn identity(meta: &Metadata) -> (u64, u64, u64, i64, i64) {
    (meta.dev(), meta.ino(), meta.len(), meta.mtime(), meta.mtime_nsec())
}

#[cfg(unix)]
fn version(meta: &Metadata) -> String {
    let (device, inode, size, modified, nanos) = identity(meta);
    format!("{device}:{inode}:{size}:{modified}:{nanos}:{}:{}", meta.ctime(), meta.ctime_nsec())
}

fn open_version(_file: &File, metadata: &Metadata) -> io::Result<String> {
    #[cfg(unix)]
    return Ok(version(metadata));
    #[cfg(windows)]
    windows::version(_file, metadata)
}

fn name_order(left: &str, right: &str) -> std::cmp::Ordering {
    left.to_lowercase().cmp(&right.to_lowercase()).then_with(|| left.cmp(right))
}

/// Validate one file name or WSL share path component.
pub fn validate_name(name: &str) -> io::Result<()> {
    if name.is_empty() || name != name.trim() || matches!(name, "." | "..")
        || name.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|', '\0']) {
        return Err(invalid("file name is invalid"));
    }
    #[cfg(windows)]
    if !windows::valid_name(name) {
        return Err(invalid("file name is invalid"));
    }
    Ok(())
}

pub fn validate_text(text: &str) -> io::Result<()> {
    if text.contains('\0') {
        return Err(invalid("binary files are not editable"));
    }
    if text.len() > MAX_TEXT_BYTES {
        return Err(invalid("file is larger than 1 MB"));
    }
    Ok(())
}

pub fn normalize_lines(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

fn denied(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cap_std::ambient_authority;

    #[test]
    fn relocation_preserves_existing_files() -> io::Result<()> {
        let storage = cap_tempfile::TempDir::new(ambient_authority())?;
        let workspace = WorkspaceFiles { root: "/fixture".into(), dir: storage.try_clone()? };
        storage.create_dir("target")?;
        storage.write("note.txt", b"original")?;
        storage.write("target/note.txt", b"already there")?;
        let note = workspace.root.join("note.txt");
        let target = workspace.root.join("target");
        let error = workspace.move_entry(&note, &target).err().expect("move must reject a collision");
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(storage.read("note.txt")?, b"original");
        assert_eq!(storage.read("target/note.txt")?, b"already there");
        let original = workspace.read(&note)?;
        let moved = workspace.rename(&note, "renamed note.txt")?;
        let stamp = moved.version.expect("rename must keep the file identity");
        assert_eq!(stamp.before, original.version);
        assert_eq!(stamp.after, workspace.read(&moved.entry.path)?.version);
        assert_eq!(storage.read("renamed note.txt")?, b"original");
        Ok(())
    }

    #[test]
    fn saved_text_preserves_encoding_and_reports_a_concurrent_disk_edit() -> io::Result<()> {
        let storage = cap_tempfile::TempDir::new(ambient_authority())?;
        let workspace = WorkspaceFiles { root: "/fixture".into(), dir: storage.try_clone()? };
        let path = workspace.root.join("note.txt");
        storage.write("note.txt", b"\xef\xbb\xbffirst\r\n")?;
        #[cfg(unix)]
        storage.set_permissions("note.txt", Permissions::from_mode(0o640))?;
        let original = workspace.read(&path)?;
        assert_eq!(original.content, "first\n");
        let saved = workspace.save(&path, "next\n", &original.version)?;
        assert_eq!(storage.read("note.txt")?, b"\xef\xbb\xbfnext\r\n");
        #[cfg(unix)]
        assert_eq!(storage.metadata("note.txt")?.mode() & 0o777, 0o640);
        storage.write("note.txt", b"external replacement\n")?;
        let error = workspace.save(&path, "stale draft\n", &saved.version).err().expect("stale save must fail");
        assert_eq!(error.to_string(), "file changed since it was opened");
        assert_eq!(storage.read("note.txt")?, b"external replacement\n");
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn recursive_deletion_unlinks_names_while_an_existing_reader_keeps_its_bytes() -> io::Result<()> {
        let storage = cap_tempfile::TempDir::new(ambient_authority())?;
        let workspace = WorkspaceFiles { root: "/fixture".into(), dir: storage.try_clone()? };
        storage.create_dir_all("session/nested")?;
        storage.write("session/nested/log", b"committed transcript")?;
        let mut reader = storage.open("session/nested/log")?;
        workspace.delete(&workspace.root.join("session"))?;
        assert!(!storage.exists("session"));
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes)?;
        assert_eq!(bytes, b"committed transcript");
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn recursive_deletion_preserves_read_only_refusal() -> io::Result<()> {
        let storage = cap_tempfile::TempDir::new(ambient_authority())?;
        let workspace = WorkspaceFiles { root: "/fixture".into(), dir: storage.try_clone()? };
        storage.create_dir("session")?;
        storage.write("session/log", b"retained transcript")?;
        let mut permissions = storage.metadata("session/log")?.permissions();
        permissions.set_readonly(true);
        storage.set_permissions("session/log", permissions.clone())?;
        let outcome = workspace.delete(&workspace.root.join("session"));
        let retained = storage.read("session/log");
        permissions.set_readonly(false);
        storage.set_permissions("session/log", permissions)?;
        assert_eq!(outcome.expect_err("read-only deletion must fail").kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(retained?, b"retained transcript");
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn windows_names_and_volume_paths_match_the_handoff_contract() {
        for name in ["NUL.txt", "COM²", "name.", "name:stream", "name\u{1}"] {
            assert!(validate_name(name).is_err(), "{name}");
        }
        assert!(validate_name("café no. 1.txt").is_ok());
        for (path, root) in [
            (r"C:\Users\name\fixture", r"C:\"),
            (r"\\server\share\Users\name\fixture", r"\\server\share\"),
        ] {
            let (volume, relative) = windows::split_root(Path::new(path)).unwrap();
            assert_eq!(volume, Path::new(root));
            assert_eq!(relative, Path::new(r"Users\name\fixture"));
        }
        assert!(windows::split_root(Path::new(r"\\.\C:\Users")).is_err());
    }
}
