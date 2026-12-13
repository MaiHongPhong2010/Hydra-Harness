//! Workspace-confined text tools and session-local observation checks.

use super::review::{self, Operation, Owner};
use super::workspace::{canonical_directory, Owned};
use hydra_desktop_rust::files::{normalize_lines, Text, WorkspaceFiles, MAX_TEXT_BYTES};
use serde::Deserialize;
use serde_json::{json, Value};
use std::io::Read as _;
use std::{
    collections::HashMap,
    io::{self, ErrorKind},
    path::{Component, Path, PathBuf},
};

#[path = "rust_host_fs_image.rs"]
mod image_read;
pub(super) use image_read::{read_image_in, ImageRead, ImageReadError};

const MAX_LINES: usize = 2_000;
const MAX_OUTPUT: usize = 32 * 1024;
const MAX_LINE_BYTES: usize = 2_000;

#[derive(Clone, Copy)]
pub(super) enum Tool {
    Read,
    ReadImage,
    Write,
    Edit,
}

#[derive(Default)]
pub(super) struct Observations {
    versions: HashMap<PathBuf, String>,
    last_touch: Option<PathBuf>,
}

/// Use the workspace registration or the working directory bound by an automation entry point.
pub(super) fn session_root(
    profile: &Path,
    session: &str,
    cwd: &str,
    use_cwd: bool,
) -> io::Result<Option<PathBuf>> {
    if use_cwd {
        let root = Path::new(cwd);
        return Ok(accessible_root(profile, root)?.then(|| root.to_path_buf()));
    }
    let registry = Owned::open(profile)?;
    let Some(root) = registry.session_root(session, cwd).map(PathBuf::from) else {
        return Ok(None);
    };
    Ok(accessible_root(profile, &root)?.then_some(root))
}

pub(super) fn accessible_root(profile: &Path, root: &Path) -> io::Result<bool> {
    let host = PathBuf::from(canonical_directory(profile)?);
    Ok(!contains(root, &host)
        && (!contains(&host, root)
            || contains(&host.join("tasks"), root)
            || contains(&host.join("worktrees"), root)))
}

fn contains(root: &Path, path: &Path) -> bool {
    #[cfg(windows)]
    {
        let fold = |part: Component<'_>| part.as_os_str().to_string_lossy().to_uppercase();
        let mut components = path.components().map(fold);
        root.components()
            .map(fold)
            .all(|part| components.next().as_ref() == Some(&part))
    }
    #[cfg(not(windows))]
    path.starts_with(root)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Read {
    file_path: String,
    offset: Option<usize>,
    limit: Option<usize>,
    #[serde(default, rename = "full")]
    _full: bool,
}

impl Read {
    fn window(&self) -> io::Result<(usize, usize)> {
        let offset = self.offset.unwrap_or(1);
        let limit = self.limit.unwrap_or(MAX_LINES);
        if offset == 0 || !(1..=MAX_LINES).contains(&limit) {
            return Err(invalid(
                "read requires a positive offset and a limit from 1 to 2000",
            ));
        }
        Ok((offset, limit))
    }
}

/// Read a session-authorized upload through its verified handle without workspace write observations.
/// The caller must authorize the exact file_path alias against this reference before calling.
pub(super) fn read_uploaded_file(
    profile: &Path,
    reference: &super::file_store::FileReference,
    arguments: &str,
) -> io::Result<String> {
    let input: Read = parse(arguments)?;
    let (offset, limit) = input.window()?;
    if input.file_path.trim().is_empty() || input.file_path.len() > 4096 {
        return Err(invalid("file_path must be a nonempty workspace path"));
    }
    if reference.bytes > MAX_TEXT_BYTES as u64 {
        return Err(invalid("file exceeds the configured size limit"));
    }
    let file = super::file_store::open_verified(profile, reference)
        .map_err(|error| io::Error::new(ErrorKind::PermissionDenied, error))?;
    let mut bytes = Vec::new();
    file.take(MAX_TEXT_BYTES.saturating_add(1) as u64)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_TEXT_BYTES {
        return Err(invalid("file exceeds the configured size limit"));
    }
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
    let content =
        std::str::from_utf8(bytes).map_err(|_| invalid("binary files are not editable"))?;
    hydra_desktop_rust::files::validate_text(content)?;
    Ok(render_text_read(
        &input.file_path.replace('\\', "/"),
        &normalize_lines(content),
        offset,
        limit,
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Write {
    file_path: String,
    content: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Edit {
    file_path: String,
    old_string: String,
    new_string: String,
    #[serde(default)]
    replace_all: bool,
}

impl Tool {
    pub const ALL: [Self; 4] = [Self::Read, Self::ReadImage, Self::Write, Self::Edit];

    pub fn name(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::ReadImage => "read_image",
            Self::Write => "write",
            Self::Edit => "edit",
        }
    }

    pub fn mutates(self) -> bool {
        !matches!(self, Self::Read | Self::ReadImage)
    }

    pub fn schema(self) -> Value {
        let (description, fields, required) = match self {
            Self::Read => (
                "Read a regular UTF-8 text file in this workspace. Returns line numbers.",
                json!({"offset":{"type":"integer","minimum":1},"limit":{"type":"integer","minimum":1,"maximum":MAX_LINES}}),
                json!(["file_path"]),
            ),
            Self::ReadImage => (
                "Read a PNG/JPEG/WebP/GIF file and return the image itself. Large images are downscaled automatically.",
                json!({}),
                json!(["file_path"]),
            ),
            Self::Write => (
                "Create or replace a UTF-8 text file in this workspace. Read existing files before replacing them.",
                json!({"content":{"type":"string"}}),
                json!(["file_path","content"]),
            ),
            Self::Edit => (
                "Replace literal text in a workspace file you have read or written.",
                json!({"old_string":{"type":"string"},"new_string":{"type":"string"},"replace_all":{"type":"boolean"}}),
                json!(["file_path","old_string","new_string"]),
            ),
        };
        let mut fields = fields;
        fields["file_path"] = json!({"type":"string","description":"Path relative to the session's current directory or an absolute path inside its workspace."});
        json!({"name":self.name(),"description":description,"parameters":{
            "type":"object","properties":fields,"required":required,"additionalProperties":false}})
    }

    pub fn execute(
        self,
        profile: &Path,
        root: PathBuf,
        cwd: &Path,
        arguments: &str,
        observed: &mut Observations,
        owner: Owner<'_>,
    ) -> io::Result<String> {
        let workspace = WorkspaceFiles::open(root)?;
        match self {
            Self::ReadImage => Err(invalid(
                "read_image requires the durable image-result dispatcher",
            )),
            Self::Read => {
                let input: Read = parse(arguments)?;
                let (offset, limit) = input.window()?;
                let path = target_in(&workspace, cwd, &input.file_path)?;
                let text = workspace.read_confined(&path)?;
                let output = render_read(&workspace, &text, offset, limit);
                observed.record(path, text.version);
                Ok(output)
            }
            Self::Write => {
                let input: Write = parse(arguments)?;
                let path = target_in(&workspace, cwd, &input.file_path)?;
                hydra_desktop_rust::files::validate_text(&input.content)?;
                let operation = match workspace.read_confined(&path) {
                    Ok(current) => {
                        observed.require(&current)?;
                        let saved = review::record(
                            profile,
                            &workspace,
                            &path,
                            owner,
                            Operation::Write,
                            Some(&current.version),
                            || {
                                Ok(workspace
                                    .save_confined(&path, &input.content, &current.version)?
                                    .version)
                            },
                        )?;
                        observed.record(path.clone(), saved);
                        "Updated"
                    }
                    Err(error) if error.kind() == ErrorKind::NotFound => {
                        let saved = review::record(
                            profile,
                            &workspace,
                            &path,
                            owner,
                            Operation::Write,
                            None,
                            || Ok(workspace.create_text(&path, &input.content)?.version),
                        )?;
                        observed.record(path.clone(), saved);
                        "Created"
                    }
                    Err(error) => return Err(error),
                };
                let path = display_path(&workspace, &path);
                Ok(format!("<path>{path}</path>\n<type>file</type>\n<content>\n{operation} file\n</content>"))
            }
            Self::Edit => {
                let input: Edit = parse(arguments)?;
                let path = target_in(&workspace, cwd, &input.file_path)?;
                let current = workspace.read_confined(&path)?;
                observed.require(&current)?;
                let edited = edit(&current.content, &input)?;
                let saved = review::record(
                    profile,
                    &workspace,
                    &path,
                    owner,
                    Operation::Edit,
                    Some(&current.version),
                    || {
                        Ok(workspace
                            .save_confined(&path, &edited, &current.version)?
                            .version)
                    },
                )?;
                observed.record(path.clone(), saved);
                let path = display_path(&workspace, &path);
                Ok(format!("The file {path} has been updated successfully."))
            }
        }
    }
}

impl Observations {
    pub fn take_touch(&mut self) -> PathBuf {
        self.last_touch
            .take()
            .expect("a successful file operation records its path")
    }

    fn record(&mut self, path: PathBuf, version: String) {
        if self.versions.len() >= 256 && !self.versions.contains_key(&path) {
            self.versions.clear();
        }
        self.last_touch = Some(path.clone());
        self.versions.insert(path, version);
    }

    fn require(&self, text: &Text) -> io::Result<()> {
        if self.versions.get(&text.path) != Some(&text.version) {
            return Err(invalid(
                "Read the current file version before modifying it.",
            ));
        }
        Ok(())
    }
}

fn parse<'a, T: Deserialize<'a>>(arguments: &'a str) -> io::Result<T> {
    serde_json::from_str(arguments).map_err(|_| invalid("Invalid workspace tool arguments"))
}

pub(super) fn target(workspace: &WorkspaceFiles, argument: &str) -> io::Result<PathBuf> {
    if argument.trim().is_empty() || argument.len() > 4096 {
        return Err(invalid("file_path must be a nonempty workspace path"));
    }
    let path = Path::new(argument);
    let relative = if path.is_absolute() {
        path.strip_prefix(&workspace.root).map_err(|_| outside())?
    } else {
        path
    };
    let mut resolved = workspace.root.clone();
    for part in relative.components() {
        match part {
            Component::Normal(part) => resolved.push(part),
            Component::CurDir => {}
            _ => return Err(outside()),
        }
    }
    if resolved == workspace.root {
        return Err(invalid("file_path must name a file"));
    }
    Ok(resolved)
}

/// Resolve a tool path from its current directory while keeping the workspace's file authority.
pub(super) fn target_in(
    workspace: &WorkspaceFiles,
    cwd: &Path,
    argument: &str,
) -> io::Result<PathBuf> {
    if argument.trim().is_empty() || argument.len() > 4096 || argument.contains('\0') {
        return Err(invalid("file_path must be a nonempty workspace path"));
    }
    let root = workspace.root.canonicalize()?;
    let cwd = cwd.canonicalize()?;
    if !cwd.is_dir() {
        return Err(invalid("current directory must be a directory"));
    }
    let relative = cwd.strip_prefix(&root).map_err(|_| outside())?;
    if Path::new(argument).is_absolute() {
        return target(workspace, argument);
    }
    let mut resolved = workspace.root.join(relative);
    for part in Path::new(argument).components() {
        match part {
            Component::Normal(part) => resolved.push(part),
            Component::CurDir => {}
            Component::ParentDir if resolved != workspace.root => {
                resolved.pop();
            }
            _ => return Err(outside()),
        }
    }
    if resolved == workspace.root {
        return Err(invalid("file_path must name a file"));
    }
    Ok(resolved)
}

fn edit(content: &str, input: &Edit) -> io::Result<String> {
    let from = normalize_lines(&input.old_string);
    let to = normalize_lines(&input.new_string);
    if from.is_empty() || from == to {
        return Err(invalid(
            "edit requires nonempty old_string and different new_string",
        ));
    }
    let matches = content.matches(&from).count();
    if matches == 0 {
        return Err(invalid("old_string does not match the current file"));
    }
    if matches != 1 && !input.replace_all {
        return Err(invalid(
            "old_string matches more than once. Specify a unique match or replace_all.",
        ));
    }
    let growth = to.len().saturating_sub(from.len()).saturating_mul(matches);
    if content.len().saturating_add(growth) > MAX_TEXT_BYTES {
        return Err(invalid("The edited file exceeds the workspace text limit"));
    }
    Ok(content.replace(&from, &to))
}

fn render_read(workspace: &WorkspaceFiles, text: &Text, offset: usize, limit: usize) -> String {
    let path = display_path(workspace, &text.path);
    render_text_read(&path, &text.content, offset, limit)
}

fn render_text_read(path: &str, content: &str, offset: usize, limit: usize) -> String {
    let mut result = format!("<path>{path}</path>\n<type>file</type>\n<content>\n");
    let total = content.lines().count();
    let mut last = offset.saturating_sub(1).min(total);
    for (index, line) in content.lines().enumerate().skip(offset - 1).take(limit) {
        let cut = line.floor_char_boundary(MAX_LINE_BYTES);
        let suffix = if cut < line.len() {
            " [line truncated]"
        } else {
            ""
        };
        let row = format!("{}: {}{suffix}\n", index + 1, &line[..cut]);
        if result.len() + row.len() > MAX_OUTPUT {
            break;
        }
        result.push_str(&row);
        last = index + 1;
    }
    result.push_str(&format!("</content>\nTotal lines: {total}."));
    if last < total {
        result.push_str(&format!(" Use offset {} to continue.", last + 1));
    }
    result
}

pub(super) fn display_path(workspace: &WorkspaceFiles, path: &Path) -> String {
    path.strip_prefix(&workspace.root)
        .expect("confined file path")
        .to_string_lossy()
        .replace('\\', "/")
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(ErrorKind::InvalidInput, message)
}

fn outside() -> io::Error {
    io::Error::new(ErrorKind::PermissionDenied, "path is outside the workspace")
}

#[cfg(test)]
mod current_directory_tests {
    use super::*;

    #[test]
    fn relative_reads_and_mutations_use_current_directory_with_shared_workspace_authority() {
        let root = tempfile::tempdir().unwrap();
        let profile = tempfile::tempdir().unwrap();
        let child = root.path().join("child");
        std::fs::create_dir(&child).unwrap();
        std::fs::write(root.path().join("note.txt"), "root").unwrap();
        std::fs::write(child.join("note.txt"), "child").unwrap();
        let mut observed = Observations::default();
        let owner = Owner {
            session: "cwd-test",
            call: "call",
            root: "call",
            seq: 0,
            turn_seq: 0,
            step_seq: 0,
            time: 0,
        };
        let read = Tool::Read
            .execute(
                profile.path(),
                root.path().into(),
                &child,
                r#"{"file_path":"note.txt"}"#,
                &mut observed,
                owner,
            )
            .unwrap();
        assert!(read.contains("1: child"));
        Tool::Edit
            .execute(
                profile.path(),
                root.path().into(),
                &child,
                r#"{"file_path":"note.txt","old_string":"child","new_string":"updated"}"#,
                &mut observed,
                owner,
            )
            .unwrap();
        Tool::Write
            .execute(
                profile.path(),
                root.path().into(),
                &child,
                r#"{"file_path":"created.txt","content":"created"}"#,
                &mut observed,
                owner,
            )
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(root.path().join("note.txt")).unwrap(),
            "root"
        );
        assert_eq!(
            std::fs::read_to_string(child.join("note.txt")).unwrap(),
            "updated"
        );
        assert_eq!(
            std::fs::read_to_string(child.join("created.txt")).unwrap(),
            "created"
        );
        let workspace = WorkspaceFiles::open(root.path().into()).unwrap();
        assert_eq!(
            target_in(&workspace, &child, "../note.txt").unwrap(),
            root.path().join("note.txt")
        );
        assert!(target_in(&workspace, &child, "../../outside.txt").is_err());
        assert!(target_in(&workspace, profile.path(), "note.txt").is_err());
    }
}

#[cfg(test)]
mod uploaded_file_tests {
    use super::super::file_store::{FileReference, StagedFile};
    use super::*;

    fn upload(profile: &Path, bytes: &[u8]) -> FileReference {
        let mut file = StagedFile::new(profile, Some("notes.txt")).unwrap();
        file.append(bytes).unwrap();
        file.finish().unwrap()
    }

    #[test]
    fn uploaded_text_uses_the_normal_read_window_and_normalizes_bom_and_lines() {
        let profile = tempfile::tempdir().unwrap();
        let reference = upload(profile.path(), b"\xef\xbb\xbfone\r\ntwo\rthree\n");
        let output = read_uploaded_file(
            profile.path(),
            &reference,
            r#"{"file_path":"upload/notes.txt","offset":2,"limit":1}"#,
        )
        .unwrap();
        assert_eq!(output, "<path>upload/notes.txt</path>\n<type>file</type>\n<content>\n2: two\n</content>\nTotal lines: 3. Use offset 3 to continue.");
    }

    #[test]
    fn uploaded_read_rejects_mutation_arguments_invalid_windows_and_nontext() {
        let profile = tempfile::tempdir().unwrap();
        let reference = upload(profile.path(), b"text");
        for arguments in [
            r#"{"file_path":"upload/notes.txt","content":"replace"}"#,
            r#"{"file_path":"upload/notes.txt","offset":0}"#,
            r#"{"file_path":"upload/notes.txt","limit":0}"#,
            r#"{"file_path":"upload/notes.txt","limit":2001}"#,
            r#"{"file_path":""}"#,
        ] {
            assert_eq!(
                read_uploaded_file(profile.path(), &reference, arguments)
                    .unwrap_err()
                    .kind(),
                ErrorKind::InvalidInput
            );
        }
        for bytes in [b"\xff".as_slice(), b"text\0binary".as_slice()] {
            let binary = upload(profile.path(), bytes);
            assert_eq!(
                read_uploaded_file(
                    profile.path(),
                    &binary,
                    r#"{"file_path":"upload/notes.txt"}"#
                )
                .unwrap_err()
                .kind(),
                ErrorKind::InvalidInput
            );
        }
        let oversized = FileReference {
            bytes: MAX_TEXT_BYTES as u64 + 1,
            ..reference.clone()
        };
        assert_eq!(
            read_uploaded_file(
                profile.path(),
                &oversized,
                r#"{"file_path":"upload/notes.txt"}"#
            )
            .unwrap_err()
            .kind(),
            ErrorKind::InvalidInput
        );
        let mismatch = FileReference {
            bytes: reference.bytes + 1,
            ..reference
        };
        assert_eq!(
            read_uploaded_file(
                profile.path(),
                &mismatch,
                r#"{"file_path":"upload/notes.txt"}"#
            )
            .unwrap_err()
            .kind(),
            ErrorKind::PermissionDenied
        );
    }

    #[test]
    fn uploaded_read_keeps_unicode_line_and_output_limits() {
        let profile = tempfile::tempdir().unwrap();
        let content = format!("{}\n", "ệ".repeat(1_000)).repeat(30);
        let reference = upload(profile.path(), content.as_bytes());
        let output = read_uploaded_file(
            profile.path(),
            &reference,
            r#"{"file_path":"upload/notes.txt"}"#,
        )
        .unwrap();
        assert!(output.contains(" [line truncated]\n"));
        assert!(output.ends_with("Total lines: 30. Use offset 17 to continue."));
        assert!(output.len() < MAX_OUTPUT + 100);
    }
}
