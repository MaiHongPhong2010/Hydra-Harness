//! Verbatim streamed files, immutable publication, and verified read handles.

use cap_std::fs::{Dir, File, OpenOptions};
use hydra_desktop_rust::files::WorkspaceFiles;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    io::{self, Read, Seek, Write},
    path::{Path, PathBuf},
};

use super::attachments::{self, Error};

pub(super) const MAX_FILE_BYTES: u64 = 9_007_199_254_740_991;

fn root() -> PathBuf {
    Path::new("attachments").join("v1")
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct FileReference {
    pub attachment_id: String,
    pub name: String,
    pub bytes: u64,
}

impl FileReference {
    pub fn from_value(value: &Value) -> Result<Self, Error> {
        let reference: Self = serde_json::from_value(value.clone()).map_err(|_| invalid())?;
        reference.validated_digest()?;
        Ok(reference)
    }

    /// Match this reference's exact native filename alias without inspecting storage.
    pub fn matches_path(&self, profile: &Path, path: &Path) -> bool {
        let Ok(expected) = self.relative_path() else {
            return false;
        };
        path.strip_prefix(profile)
            .is_ok_and(|relative| relative == expected)
    }

    fn validated_digest(&self) -> Result<&str, Error> {
        if self.bytes > MAX_FILE_BYTES
            || usize::try_from(self.bytes).is_err()
            || self.name != file_leaf_name(Some(&self.name))
        {
            return Err(invalid());
        }
        attachments::identifier_digest(&self.attachment_id)
    }

    fn relative_path(&self) -> Result<PathBuf, Error> {
        let digest = self.validated_digest()?;
        Ok(root()
            .join("files")
            .join(&digest[..2])
            .join(digest)
            .join(&self.name))
    }
}

/// Strip client paths and preserve a portable UTF-8 leaf of at most 255 bytes.
pub(super) fn file_leaf_name(value: Option<&str>) -> String {
    let leaf = value
        .unwrap_or("file")
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("");
    let clean: String = leaf
        .chars()
        .filter(|c| !c.is_ascii_control())
        .map(|c| if "<>:\"|?*".contains(c) { '_' } else { c })
        .collect();
    let mut name = clean.trim().trim_end_matches(['.', ' ']).to_owned();
    let stem = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end_matches(['.', ' '])
        .to_ascii_lowercase();
    let numbered = stem
        .strip_prefix("com")
        .or_else(|| stem.strip_prefix("lpt"));
    if matches!(stem.as_str(), "con" | "prn" | "aux" | "nul")
        || numbered.is_some_and(|n| matches!(n.as_bytes(), [b'1'..=b'9']))
    {
        name.insert(0, '_');
    }
    let mut end = name.len().min(255);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    name.truncate(end);
    let name = name.trim_end_matches(['.', ' ']);
    if matches!(name, "" | "." | "..") {
        "file".into()
    } else {
        name.into()
    }
}

/// Owns an anonymous private file; dropping an unfinished upload removes it.
/// Callers bound ingress and run disk operations on a blocking worker.
pub(super) struct StagedFile {
    files: WorkspaceFiles,
    file: File,
    hash: Sha256,
    bytes: u64,
    name: String,
    poisoned: bool,
}

impl StagedFile {
    pub fn new(profile: &Path, name: Option<&str>) -> Result<Self, Error> {
        let files = WorkspaceFiles::open(profile.to_owned()).map_err(|_| write_error())?;
        let directory = private_directory(&files, &root().join("tmp"))?;
        let file = cap_tempfile::TempFile::new_anonymous(&directory).map_err(|_| write_error())?;
        Ok(Self {
            files,
            file,
            hash: Sha256::new(),
            bytes: 0,
            name: file_leaf_name(name),
            poisoned: false,
        })
    }

    pub fn append(&mut self, chunk: &[u8]) -> Result<(), Error> {
        if self.poisoned {
            return Err(write_error());
        }
        let Some(bytes) = self
            .bytes
            .checked_add(chunk.len() as u64)
            .filter(|bytes| *bytes <= MAX_FILE_BYTES && usize::try_from(*bytes).is_ok())
        else {
            self.poisoned = true;
            return Err(Error(
                "FILE_TOO_LARGE",
                "File exceeds the supported byte length.",
            ));
        };
        self.poisoned = true;
        self.file.write_all(chunk).map_err(|_| write_error())?;
        self.hash.update(chunk);
        self.bytes = bytes;
        self.poisoned = false;
        Ok(())
    }

    /// Publish exact bytes before the host mints a session-scoped upload receipt.
    pub fn finish(mut self) -> Result<FileReference, Error> {
        if self.poisoned {
            return Err(write_error());
        }
        self.file.sync_all().map_err(|_| write_error())?;
        let digest = hex(self.hash.finalize());
        let reference = FileReference {
            attachment_id: format!("sha256:{digest}"),
            name: self.name,
            bytes: self.bytes,
        };
        let object = root().join("file-objects").join(&digest[..2]).join(&digest);
        for path in [object, reference.relative_path()?] {
            publish(&self.files, &mut self.file, &path, self.bytes, &digest)?;
        }
        Ok(reference)
    }
}

fn private_directory(files: &WorkspaceFiles, relative: &Path) -> Result<Dir, Error> {
    let mut path = files.root.clone();
    let mut directory = files
        .open_private_directory(&path, false)
        .map_err(|_| write_error())?;
    for component in relative.components() {
        #[cfg(unix)]
        let parent = directory;
        path.push(component);
        directory = files
            .open_private_directory(&path, true)
            .map_err(|_| write_error())?;
        #[cfg(unix)]
        parent
            .open(".")
            .and_then(|dir| dir.sync_all())
            .map_err(|_| write_error())?;
    }
    Ok(directory)
}

struct Temporary<'a> {
    directory: &'a Dir,
    name: String,
}
impl Drop for Temporary<'_> {
    fn drop(&mut self) {
        let _ = self.directory.remove_file(&self.name);
    }
}

fn publish(
    files: &WorkspaceFiles,
    source: &mut File,
    path: &Path,
    bytes: u64,
    digest: &str,
) -> Result<(), Error> {
    let directory = private_directory(files, path.parent().ok_or_else(invalid)?)?;
    let temporary = Temporary {
        directory: &directory,
        name: format!(".file-{}", uuid::Uuid::new_v4()),
    };
    let mut options = OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use cap_std::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut output = directory
        .open_with(&temporary.name, &options)
        .map_err(|_| write_error())?;
    source.rewind().map_err(|_| write_error())?;
    if io::copy(&mut source.take(bytes + 1), &mut output).map_err(|_| write_error())? != bytes {
        return Err(corrupt());
    }
    output.sync_all().map_err(|_| write_error())?;
    drop(output);
    let name = path.file_name().ok_or_else(invalid)?;
    match directory.hard_link(&temporary.name, &directory, name) {
        Ok(()) => directory
            .remove_file(&temporary.name)
            .map_err(|_| write_error())?,
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(_) => return Err(write_error()),
    }
    let _file = verified_object(&directory, name, bytes, digest)?;
    #[cfg(unix)]
    directory
        .open(".")
        .and_then(|file| file.sync_all())
        .map_err(|_| write_error())?;
    Ok(())
}

/// Verify the complete object without aggregating bytes, and return a rewound read handle.
/// This checks storage integrity only; session authorization belongs to the caller.
pub(super) fn open_verified(profile: &Path, reference: &FileReference) -> Result<File, Error> {
    let relative = reference.relative_path()?;
    let files = WorkspaceFiles::open(profile.to_owned()).map_err(read_error)?;
    let directory = files
        .open_private_directory(&profile.join(relative.parent().ok_or_else(invalid)?), false)
        .map_err(read_error)?;
    verified_object(
        &directory,
        relative.file_name().ok_or_else(invalid)?,
        reference.bytes,
        reference.validated_digest()?,
    )
}

/// Resolve an immutable filename alias after bounded-memory integrity verification.
pub(super) fn readable_path(profile: &Path, reference: &FileReference) -> Result<PathBuf, Error> {
    let _file = open_verified(profile, reference)?;
    Ok(profile.join(reference.relative_path()?))
}

fn verified_object(
    directory: &Dir,
    name: &std::ffi::OsStr,
    bytes: u64,
    expected: &str,
) -> Result<File, Error> {
    let bytes = usize::try_from(bytes).map_err(|_| invalid())?;
    let mut file = attachments::open_image_object(directory, name, false)?;
    attachments::check_image_object(&file, bytes)?;
    let seal = !attachments::image_is_readonly(&file)?;
    if seal {
        drop(file);
        file = attachments::open_image_object(directory, name, true)?;
        attachments::check_image_object(&file, bytes)?;
    }
    let mut hash = Sha256::new();
    let mut count = 0u64;
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer).map_err(read_error)?;
        if read == 0 {
            break;
        }
        count += read as u64;
        if count > bytes as u64 {
            return Err(corrupt());
        }
        hash.update(&buffer[..read]);
    }
    if count != bytes as u64 || hex(hash.finalize()) != expected {
        return Err(corrupt());
    }
    attachments::check_image_object(&file, bytes)?;
    if seal {
        #[cfg(unix)]
        {
            use cap_std::fs::{Permissions, PermissionsExt};
            file.set_permissions(Permissions::from_mode(0o400))
                .map_err(|_| write_error())?;
        }
        #[cfg(not(unix))]
        {
            let mut permissions = file.metadata().map_err(read_error)?.permissions();
            permissions.set_readonly(true);
            file.set_permissions(permissions)
                .map_err(|_| write_error())?;
        }
        #[cfg(unix)]
        file.sync_all().map_err(|_| write_error())?;
        if !attachments::image_is_readonly(&file)? {
            return Err(write_error());
        }
    }
    file.rewind().map_err(read_error)?;
    Ok(file)
}

fn hex(bytes: impl AsRef<[u8]>) -> String {
    bytes
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}
fn invalid() -> Error {
    Error(
        "INVALID_ATTACHMENT_REF",
        "File attachment reference is invalid.",
    )
}
fn corrupt() -> Error {
    Error(
        "ATTACHMENT_CORRUPT",
        "Stored file attachment failed integrity verification.",
    )
}
fn write_error() -> Error {
    Error(
        "ATTACHMENT_WRITE_FAILED",
        "Unable to persist file attachment.",
    )
}
fn read_error(error: io::Error) -> Error {
    if error.kind() == io::ErrorKind::NotFound {
        Error("ATTACHMENT_NOT_FOUND", "File attachment object is missing.")
    } else {
        Error("ATTACHMENT_READ_FAILED", "Unable to read file attachment.")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filenames_strip_paths_and_remain_portable_utf8() {
        for (input, expected) in [
            (None, "file"),
            (Some("C:\\secret\\notes.pdf"), "notes.pdf"),
            (Some("/tmp/NUL.txt"), "_NUL.txt"),
            (Some("a<>:|?*\0. "), "a______"),
            (Some(".."), "file"),
        ] {
            assert_eq!(file_leaf_name(input), expected);
        }
        let name = file_leaf_name(Some(&"ệ".repeat(100)));
        assert_eq!(name.len(), 255);
        assert!(attachments::is_file_name(&name));
    }

    #[test]
    fn streamed_files_preserve_bytes_identity_names_and_empty_objects() {
        let profile = tempfile::tempdir().unwrap();
        let data = b"\0binary\xff\nPDF content";
        let mut staged = StagedFile::new(profile.path(), Some("/client/notes.pdf")).unwrap();
        for chunk in data.chunks(3) {
            staged.append(chunk).unwrap();
        }
        let reference = staged.finish().unwrap();
        assert_eq!(reference.bytes, data.len() as u64);
        assert_eq!(
            reference.attachment_id,
            format!("sha256:{}", attachments::digest(data))
        );
        assert_eq!(reference.name, "notes.pdf");
        let mut recovered = Vec::new();
        open_verified(profile.path(), &reference)
            .unwrap()
            .read_to_end(&mut recovered)
            .unwrap();
        assert_eq!(recovered, data);
        let path = readable_path(profile.path(), &reference).unwrap();
        assert!(std::fs::metadata(path).unwrap().permissions().readonly());
        let mut alias = StagedFile::new(profile.path(), Some("other.bin")).unwrap();
        alias.append(data).unwrap();
        let alias = alias.finish().unwrap();
        assert_eq!(alias.attachment_id, reference.attachment_id);
        assert_ne!(
            readable_path(profile.path(), &alias).unwrap(),
            readable_path(profile.path(), &reference).unwrap()
        );
        let empty = StagedFile::new(profile.path(), None)
            .unwrap()
            .finish()
            .unwrap();
        assert_eq!(empty.bytes, 0);
        assert_eq!(
            open_verified(profile.path(), &empty)
                .unwrap()
                .metadata()
                .unwrap()
                .len(),
            0
        );
        assert!(FileReference::from_value(&serde_json::to_value(empty).unwrap()).is_ok());
    }

    #[test]
    fn corrupt_mutable_objects_are_rejected_without_sealing() {
        let profile = tempfile::tempdir().unwrap();
        let reference = FileReference {
            attachment_id: format!("sha256:{}", attachments::digest(b"good")),
            name: "notes.txt".into(),
            bytes: 4,
        };
        let path = profile.path().join(reference.relative_path().unwrap());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"evil").unwrap();
        assert_eq!(
            readable_path(profile.path(), &reference).unwrap_err().0,
            "ATTACHMENT_CORRUPT"
        );
        assert!(!std::fs::metadata(&path).unwrap().permissions().readonly());
    }

    #[test]
    fn hardlinks_are_rejected_before_permissions_change() {
        let profile = tempfile::tempdir().unwrap();
        let reference = FileReference {
            attachment_id: format!("sha256:{}", attachments::digest(b"good")),
            name: "notes.txt".into(),
            bytes: 4,
        };
        let path = profile.path().join(reference.relative_path().unwrap());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let outside = profile.path().join("outside");
        std::fs::write(&outside, b"good").unwrap();
        std::fs::hard_link(&outside, &path).unwrap();
        assert_eq!(
            readable_path(profile.path(), &reference).unwrap_err().0,
            "ATTACHMENT_CORRUPT"
        );
        assert!(!std::fs::metadata(outside).unwrap().permissions().readonly());
    }

    #[test]
    fn references_reject_paths_and_unsupported_sizes() {
        let id = format!("sha256:{}", attachments::digest(b""));
        for (name, bytes) in [
            ("../secret", 0),
            ("NUL.txt", 0),
            ("file", MAX_FILE_BYTES + 1),
        ] {
            assert!(FileReference::from_value(
                &serde_json::json!({"attachmentId":id,"name":name,"bytes":bytes})
            )
            .is_err());
        }
        assert!(FileReference::from_value(
            &serde_json::json!({"attachmentId":"sha256:bad","name":"file","bytes":0})
        )
        .is_err());
    }

    #[test]
    fn alias_matching_is_pure_and_scoped_to_valid_reference_and_profile() {
        let profile = Path::new("E:/unused-profile");
        let mut reference = FileReference {
            attachment_id: format!("sha256:{}", attachments::digest(b"")),
            name: "empty.txt".into(),
            bytes: 0,
        };
        let alias = profile.join(reference.relative_path().unwrap());
        assert!(reference.matches_path(profile, &alias));
        assert!(!reference.matches_path(Path::new("E:/foreign-profile"), &alias));
        assert!(!reference.matches_path(profile, &alias.with_file_name("other.txt")));
        assert!(!reference.matches_path(
            profile,
            &alias.parent().unwrap().join("..").join("empty.txt")
        ));
        reference.name = "../empty.txt".into();
        assert!(!reference.matches_path(profile, &alias));
    }

    #[test]
    fn archived_copy_preserves_binary_and_empty_files_and_rejects_empty_video() {
        let profile = tempfile::tempdir().unwrap();
        for data in [b"binary\0\xff\n".as_slice(), b"".as_slice()] {
            let mut staged = StagedFile::new(profile.path(), Some("file.bin")).unwrap();
            staged.append(data).unwrap();
            let reference = staged.finish().unwrap();
            let mut output = Vec::new();
            attachments::write_archived_file(
                profile.path(),
                &reference.attachment_id,
                &reference.name,
                reference.bytes as usize,
                &mut output,
            )
            .unwrap();
            assert_eq!(output, data);
        }
        let video: attachments::MediaReference = serde_json::from_value(serde_json::json!({"attachmentId":format!("sha256:{}",attachments::digest(b"")),"mediaType":"video/mp4","name":"empty.mp4","bytes":0})).unwrap();
        assert!(video
            .write_archive(profile.path(), &mut Vec::new())
            .is_err());
    }

    #[test]
    fn overflow_poisoning_prevents_partial_publication() {
        let profile = tempfile::tempdir().unwrap();
        let mut staged = StagedFile::new(profile.path(), None).unwrap();
        staged.bytes = MAX_FILE_BYTES;
        assert_eq!(staged.append(b"x").unwrap_err().0, "FILE_TOO_LARGE");
        assert!(staged.finish().is_err());
        assert!(!profile.path().join(root()).join("file-objects").exists());
    }

    #[test]
    fn resolved_receipts_preserve_prompt_order_and_unresolved_receipts_fail() {
        use attachments::{Prepared, PromptPart, StagedAttachment};
        let reference = FileReference {
            attachment_id: format!("sha256:{}", attachments::digest(b"")),
            name: "file".into(),
            bytes: 0,
        };
        let parts = vec![
            PromptPart::Text {
                text: "before".into(),
            },
            PromptPart::File {
                receipt_id: "receipt".into(),
            },
            PromptPart::Text {
                text: "after".into(),
            },
        ];
        let prepared = Prepared::with_uploads(parts, super::super::request_image::Config::default(), |id| {
            (id == "receipt").then(|| StagedAttachment::File(reference.clone()))
        }).unwrap();
        assert_eq!(
            prepared.content,
            serde_json::json!([{"type":"text","text":"before"},{"type":"file","attachment":reference},{"type":"text","text":"after"}])
        );
        assert_eq!(
            Prepared::new(vec![PromptPart::File {
                receipt_id: "foreign".into()
            }])
            .err()
            .unwrap()
            .0,
            "FILE_NOT_STAGED"
        );
    }

    #[cfg(unix)]
    #[test]
    fn symbolic_file_alias_is_rejected() {
        let profile = tempfile::tempdir().unwrap();
        let reference = FileReference {
            attachment_id: format!("sha256:{}", attachments::digest(b"good")),
            name: "notes.txt".into(),
            bytes: 4,
        };
        let path = profile.path().join(reference.relative_path().unwrap());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let outside = profile.path().join("outside");
        std::fs::write(&outside, b"good").unwrap();
        std::os::unix::fs::symlink(outside, path).unwrap();
        assert!(readable_path(profile.path(), &reference).is_err());
    }
}
