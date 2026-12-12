//! Bounded workspace text pages and raw byte windows from one confined file handle.

use cap_std::fs::File;
use hydra_desktop_rust::files::{FileMetadata, WorkspaceFiles};
use serde::Serialize;
use serde_json::{json, Value};
use std::{
    io::{self, Read, Seek, SeekFrom},
    path::{Component, Path, PathBuf},
};
use tokio::sync::watch;

const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;
const CHUNK_BYTES: usize = 8192;

#[derive(Clone, Copy)]
pub(super) struct Limits {
    pub max_bytes: usize,
    pub max_file_bytes: usize,
    pub max_lines: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_bytes: 2 * 1024 * 1024,
            max_file_bytes: 32 * 1024 * 1024,
            max_lines: 5000,
        }
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct TextRange {
    pub offset: Option<u64>,
    pub limit: Option<u64>,
}

#[derive(Clone, Copy, Default)]
pub(super) struct ByteRange {
    pub offset: Option<u64>,
    pub length: Option<u64>,
}

#[derive(Debug)]
pub(super) struct Error {
    pub code: &'static str,
    pub message: &'static str,
    pub details: Value,
}

impl Error {
    pub fn value(&self) -> Value {
        json!({"ok":false,"error":{"code":self.code,"message":self.message,"details":self.details}})
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct TextPage {
    pub absolute_path: PathBuf,
    pub version: String,
    pub bytes: u64,
    pub offset: u64,
    pub text: String,
    pub lines: u64,
    pub eof: bool,
}

#[derive(Debug)]
pub(super) struct BytePage {
    pub absolute_path: PathBuf,
    pub version: String,
    pub bytes: u64,
    pub offset: u64,
    pub data: Vec<u8>,
    pub eof: bool,
}

impl BytePage {
    /// The HTTP carrier sends these fields separately from the unchanged raw data.
    pub fn metadata(&self) -> Value {
        json!({"absolutePath":self.absolute_path,"version":self.version,"bytes":self.bytes,
            "offset":self.offset,"eof":self.eof})
    }
}

fn failure(code: &'static str, message: &'static str) -> Error {
    Error {
        code,
        message,
        details: json!({}),
    }
}

fn bad_request() -> Error {
    failure(
        "gateway/bad-request",
        "The requested file page or byte window is invalid.",
    )
}

fn too_large(limit: usize) -> Error {
    Error {
        code: "workspace-file/too-large",
        message: "The requested file content exceeds its configured byte limit.",
        details: json!({"limit":limit}),
    }
}

fn not_text() -> Error {
    failure(
        "workspace-file/not-text",
        "The requested page is not UTF-8 text.",
    )
}

fn io_error(error: io::Error) -> Error {
    match error.kind() {
        io::ErrorKind::NotFound => failure("workspace-file/not-found", "The file does not exist."),
        io::ErrorKind::IsADirectory | io::ErrorKind::InvalidInput => failure(
            "workspace-file/not-regular-file",
            "The path is not a regular file.",
        ),
        _ => failure(
            "workspace-file/access-denied",
            "The file is not readable within the session workspace.",
        ),
    }
}

fn canceled(cancel: &watch::Receiver<bool>) -> Result<(), Error> {
    if *cancel.borrow() {
        return Err(failure("gateway/cancelled", "The file read was cancelled."));
    }
    Ok(())
}

fn target(files: &WorkspaceFiles, requested: &str) -> Result<PathBuf, Error> {
    if requested.contains('\0') {
        return Err(bad_request());
    }
    super::fs_tools::target(files, requested).map_err(|error| match error.kind() {
        io::ErrorKind::InvalidInput => bad_request(),
        _ => io_error(error),
    })
}

fn open(files: &WorkspaceFiles, path: &Path) -> Result<(File, FileMetadata), Error> {
    let file = files.open_confined(path).map_err(io_error)?;
    let metadata = WorkspaceFiles::metadata_from_handle(&file).map_err(io_error)?;
    Ok((file, metadata))
}

fn unchanged(file: &File, before: &FileMetadata) -> Result<(), Error> {
    let after = WorkspaceFiles::metadata_from_handle(file).map_err(io_error)?;
    if before.version != after.version || before.bytes != after.bytes {
        return Err(failure(
            "workspace-file/source-changed",
            "The file changed while its content was read.",
        ));
    }
    Ok(())
}

/// Read one UTF-8 page, retaining only selected lines and one bounded input chunk.
pub(super) fn read_text(
    files: &WorkspaceFiles,
    requested: &str,
    range: TextRange,
    limits: Limits,
    cancel: &watch::Receiver<bool>,
) -> Result<TextPage, Error> {
    let offset = range.offset.unwrap_or(1);
    let limit = range.limit.unwrap_or(limits.max_lines as u64);
    if offset == 0
        || offset > MAX_SAFE_INTEGER
        || limit == 0
        || limit > limits.max_lines as u64
        || limit > MAX_SAFE_INTEGER
        || offset
            .checked_add(limit - 1)
            .is_none_or(|last| last > MAX_SAFE_INTEGER)
    {
        return Err(bad_request());
    }
    canceled(cancel)?;
    let path = target(files, requested)?;
    let (mut file, metadata) = open(files, &path)?;
    let page = cut_page(&mut file, offset, limit, limits.max_bytes, cancel)?;
    unchanged(&file, &metadata)?;
    canceled(cancel)?;
    Ok(TextPage {
        absolute_path: path,
        version: metadata.version,
        bytes: metadata.bytes,
        offset,
        text: page.text,
        lines: page.lines,
        eof: page.eof,
    })
}

/// Read a complete file or a zero-based byte window without decoding its contents.
pub(super) fn read_bytes(
    files: &WorkspaceFiles,
    requested: &str,
    base_file: Option<&str>,
    range: Option<ByteRange>,
    limits: Limits,
    cancel: &watch::Receiver<bool>,
) -> Result<BytePage, Error> {
    let (offset, length) = match range {
        Some(range) => {
            let offset = range.offset.unwrap_or(0);
            let length = range.length.unwrap_or(limits.max_bytes as u64);
            if length == 0
                || offset > MAX_SAFE_INTEGER
                || offset
                    .checked_add(length)
                    .is_none_or(|end| end > MAX_SAFE_INTEGER)
            {
                return Err(bad_request());
            }
            if length > limits.max_bytes as u64 {
                return Err(too_large(limits.max_bytes));
            }
            (offset, length as usize)
        }
        None => (0, limits.max_file_bytes),
    };
    canceled(cancel)?;
    let path = match base_file {
        Some(base) => relative_target(files, base, requested)?,
        None => target(files, requested)?,
    };
    let (mut file, metadata) = open(files, &path)?;
    if range.is_none() && metadata.bytes > length as u64 {
        return Err(too_large(length));
    }
    let available = metadata.bytes.saturating_sub(offset);
    let size = available.min(length as u64) as usize;
    file.seek(SeekFrom::Start(offset)).map_err(io_error)?;
    let data = read_window(&mut file, size, cancel)?;
    unchanged(&file, &metadata)?;
    canceled(cancel)?;
    if data.len() != size {
        return Err(failure(
            "workspace-file/source-changed",
            "The file changed while its content was read.",
        ));
    }
    let eof = offset.saturating_add(data.len() as u64) >= metadata.bytes;
    Ok(BytePage {
        absolute_path: path,
        version: metadata.version,
        bytes: metadata.bytes,
        offset,
        data,
        eof,
    })
}

fn relative_target(files: &WorkspaceFiles, base: &str, requested: &str) -> Result<PathBuf, Error> {
    let relative = requested.replace('\\', "/");
    let scheme = relative.split_once(':').is_some_and(|(prefix, _)| {
        prefix
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphabetic)
            && prefix
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'-' | b'.'))
    });
    if relative.is_empty() || relative.starts_with('/') || scheme || relative.contains('\0') {
        return Err(bad_request());
    }
    let base = target(files, base)?;
    open(files, &base)?;
    let mut path = base.parent().ok_or_else(bad_request)?.to_path_buf();
    for component in Path::new(&relative).components() {
        match component {
            Component::Normal(name) => path.push(name),
            Component::CurDir => {}
            Component::ParentDir if path != files.root => {
                path.pop();
            }
            _ => {
                return Err(failure(
                    "workspace-file/access-denied",
                    "The related file lies outside the session workspace.",
                ))
            }
        }
    }
    target(files, path.to_str().ok_or_else(bad_request)?)
}

fn read_window(
    reader: &mut impl Read,
    size: usize,
    cancel: &watch::Receiver<bool>,
) -> Result<Vec<u8>, Error> {
    let mut bytes = Vec::with_capacity(size);
    let mut chunk = [0_u8; CHUNK_BYTES];
    while bytes.len() < size {
        canceled(cancel)?;
        let remaining = (size - bytes.len()).min(chunk.len());
        let read = reader.read(&mut chunk[..remaining]).map_err(io_error)?;
        if read == 0 {
            break;
        }
        bytes.extend_from_slice(&chunk[..read]);
    }
    Ok(bytes)
}

struct Page {
    text: String,
    lines: u64,
    eof: bool,
}

#[derive(Default)]
struct Utf8 {
    remaining: u8,
    minimum: u8,
    maximum: u8,
}

impl Utf8 {
    fn accept(&mut self, byte: u8) -> Result<(), Error> {
        if self.remaining != 0 {
            if !(self.minimum..=self.maximum).contains(&byte) {
                return Err(not_text());
            }
            self.remaining -= 1;
            self.minimum = 0x80;
            self.maximum = 0xbf;
            return Ok(());
        }
        let (remaining, minimum, maximum) = match byte {
            0x01..=0x7f => return Ok(()),
            0xc2..=0xdf => (1, 0x80, 0xbf),
            0xe0 => (2, 0xa0, 0xbf),
            0xe1..=0xec | 0xee..=0xef => (2, 0x80, 0xbf),
            0xed => (2, 0x80, 0x9f),
            0xf0 => (3, 0x90, 0xbf),
            0xf1..=0xf3 => (3, 0x80, 0xbf),
            0xf4 => (3, 0x80, 0x8f),
            _ => return Err(not_text()),
        };
        self.remaining = remaining;
        self.minimum = minimum;
        self.maximum = maximum;
        Ok(())
    }
}

struct PageCutter {
    offset: u64,
    last: u64,
    max_bytes: usize,
    line: u64,
    lines: u64,
    started: bool,
    bytes: Vec<u8>,
    utf8: Utf8,
}

impl PageCutter {
    fn push(&mut self, byte: u8) -> Result<bool, Error> {
        self.utf8.accept(byte)?;
        if self.line > self.last {
            return Ok(self.utf8.remaining == 0);
        }
        if self.line >= self.offset {
            if !self.started {
                if self.lines > 0 {
                    self.bytes.push(b'\n');
                }
                self.lines += 1;
                self.started = true;
            }
            if byte != b'\n' {
                self.bytes.push(byte);
            }
            if self.bytes.len() > self.max_bytes {
                return Err(too_large(self.max_bytes));
            }
        }
        if byte == b'\n' {
            self.line += 1;
            self.started = false;
        }
        Ok(false)
    }

    fn finish(self, eof: bool) -> Result<Page, Error> {
        if self.utf8.remaining != 0 {
            return Err(not_text());
        }
        Ok(Page {
            text: String::from_utf8(self.bytes).map_err(|_| not_text())?,
            lines: self.lines,
            eof,
        })
    }
}

fn cut_page(
    reader: &mut impl Read,
    offset: u64,
    limit: u64,
    max_bytes: usize,
    cancel: &watch::Receiver<bool>,
) -> Result<Page, Error> {
    let mut cutter = PageCutter {
        offset,
        last: offset + limit - 1,
        max_bytes,
        line: 1,
        lines: 0,
        started: false,
        bytes: Vec::new(),
        utf8: Utf8::default(),
    };
    let prefix = read_window(reader, 3, cancel)?;
    if prefix.as_slice() != b"\xef\xbb\xbf" {
        for byte in prefix {
            if cutter.push(byte)? {
                return cutter.finish(false);
            }
        }
    }
    let mut chunk = [0_u8; CHUNK_BYTES];
    loop {
        canceled(cancel)?;
        let read = reader.read(&mut chunk).map_err(io_error)?;
        if read == 0 {
            return cutter.finish(true);
        }
        for byte in chunk[..read].iter().copied() {
            if cutter.push(byte)? {
                return cutter.finish(false);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        io::Cursor,
        sync::{
            atomic::{AtomicUsize, Ordering},
            Arc,
        },
    };

    fn signal() -> watch::Receiver<bool> {
        watch::channel(false).1
    }

    #[test]
    fn text_pages_distinguish_empty_lines_from_offsets_past_eof_and_count_utf8_bytes() {
        for (input, offset, limit, text, lines, eof) in [
            ("", 1, 2, "", 0, true),
            ("\n", 1, 2, "", 1, true),
            ("one\ntwo\n", 1, 2, "one\ntwo", 2, true),
            ("one\ntwo\n", 1, 1, "one", 1, false),
            ("one\ntwo\n", 2, 1, "two", 1, true),
            ("one\ntwo\n", 3, 2, "", 0, true),
            ("one\n\n", 2, 1, "", 1, true),
            ("\u{feff}a\r\nb", 1, 1, "a\r", 1, false),
            ("Trời\n世界", 2, 1, "世界", 1, true),
        ] {
            let page = cut_page(
                &mut Cursor::new(input.as_bytes()),
                offset,
                limit,
                128,
                &signal(),
            )
            .unwrap();
            assert_eq!(
                (page.text.as_str(), page.lines, page.eof),
                (text, lines, eof)
            );
        }
        assert!(cut_page(&mut Cursor::new("世界".as_bytes()), 1, 1, 6, &signal()).is_ok());
        assert_eq!(
            cut_page(&mut Cursor::new("世界".as_bytes()), 1, 1, 5, &signal())
                .err()
                .unwrap()
                .code,
            "workspace-file/too-large"
        );
        assert!(cut_page(&mut Cursor::new(b"abc\n"), 1, 1, 3, &signal()).is_ok());
    }

    struct ReadCounter {
        data: Cursor<Vec<u8>>,
        read: Arc<AtomicUsize>,
    }

    impl Read for ReadCounter {
        fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
            let read = self.data.read(output)?;
            self.read.fetch_add(read, Ordering::Relaxed);
            Ok(read)
        }
    }

    #[test]
    fn pages_stop_after_the_requested_window_and_validate_streaming_unicode() {
        let count = Arc::new(AtomicUsize::new(0));
        let mut bytes = b"first\nsecond\n".to_vec();
        bytes.resize(1024 * 1024, b'x');
        let mut reader = ReadCounter {
            data: Cursor::new(bytes),
            read: Arc::clone(&count),
        };
        let page = cut_page(&mut reader, 1, 1, 128, &signal()).unwrap();
        assert_eq!(page.text, "first");
        assert!(!page.eof);
        assert!(count.load(Ordering::Relaxed) <= CHUNK_BYTES + 3);

        let mut split = vec![b'a'; CHUNK_BYTES + 2];
        split.extend_from_slice("世界".as_bytes());
        assert!(cut_page(&mut Cursor::new(split), 1, 1, CHUNK_BYTES + 9, &signal()).is_ok());
        for invalid in [
            vec![0xc0, 0xaf],
            vec![0xed, 0xa0, 0x80],
            vec![0xf4, 0x90, 0x80, 0x80],
            vec![0xe4, 0xb8],
            vec![b'a', 0, b'b'],
        ] {
            assert_eq!(
                cut_page(&mut Cursor::new(invalid), 1, 1, 128, &signal())
                    .err()
                    .unwrap()
                    .code,
                "workspace-file/not-text"
            );
        }
    }

    #[test]
    fn bytes_preserve_binary_data_and_range_caps_are_independent_of_complete_file_caps() {
        let directory = tempfile::tempdir().unwrap();
        let files = WorkspaceFiles::open(directory.path().to_path_buf()).unwrap();
        let bytes = [0, 0xff, b'a', b'\n', 0x80];
        fs::write(directory.path().join("raw.bin"), bytes).unwrap();
        let limits = Limits {
            max_bytes: 3,
            max_file_bytes: 2,
            max_lines: 5,
        };
        assert_eq!(
            read_bytes(&files, "raw.bin", None, None, limits, &signal())
                .unwrap_err()
                .code,
            "workspace-file/too-large"
        );
        let page = read_bytes(
            &files,
            "raw.bin",
            None,
            Some(ByteRange {
                offset: Some(1),
                length: Some(3),
            }),
            limits,
            &signal(),
        )
        .unwrap();
        assert_eq!(page.data, [0xff, b'a', b'\n']);
        assert_eq!((page.offset, page.bytes, page.eof), (1, 5, false));
        let eof = read_bytes(
            &files,
            "raw.bin",
            None,
            Some(ByteRange {
                offset: Some(4),
                length: Some(3),
            }),
            limits,
            &signal(),
        )
        .unwrap();
        assert_eq!(eof.data, [0x80]);
        assert!(eof.eof);
        let past = read_bytes(
            &files,
            "raw.bin",
            None,
            Some(ByteRange {
                offset: Some(20),
                length: None,
            }),
            limits,
            &signal(),
        )
        .unwrap();
        assert!(past.data.is_empty() && past.eof);
        assert_eq!(
            page.version,
            files
                .stat_confined(&directory.path().join("raw.bin"))
                .unwrap()
                .version
        );
        assert_eq!(
            read_text(&files, "raw.bin", TextRange::default(), limits, &signal())
                .unwrap_err()
                .code,
            "workspace-file/not-text"
        );
    }

    #[test]
    fn related_reads_authorize_the_base_file_and_normalize_only_inside_the_workspace() {
        let directory = tempfile::tempdir().unwrap();
        let files = WorkspaceFiles::open(directory.path().to_path_buf()).unwrap();
        fs::create_dir(directory.path().join("docs")).unwrap();
        fs::write(directory.path().join("docs/base.md"), "base").unwrap();
        fs::write(directory.path().join("asset.bin"), b"image").unwrap();
        let page = read_bytes(
            &files,
            "../asset.bin",
            Some("docs/base.md"),
            None,
            Limits::default(),
            &signal(),
        )
        .unwrap();
        assert_eq!(page.data, b"image");
        for path in [
            "../../outside",
            "https://example.com/a",
            "C:/outside",
            "\\server\\asset",
            "",
            "a\0b",
        ] {
            assert!(
                read_bytes(
                    &files,
                    path,
                    Some("docs/base.md"),
                    None,
                    Limits::default(),
                    &signal()
                )
                .is_err(),
                "{path}"
            );
        }
        assert_eq!(
            read_bytes(
                &files,
                "asset.bin",
                Some("missing.md"),
                None,
                Limits::default(),
                &signal()
            )
            .unwrap_err()
            .code,
            "workspace-file/not-found"
        );
        fs::hard_link(
            directory.path().join("asset.bin"),
            directory.path().join("linked.bin"),
        )
        .unwrap();
        assert!(read_bytes(
            &files,
            "linked.bin",
            None,
            None,
            Limits::default(),
            &signal()
        )
        .is_err());
    }

    #[test]
    fn invalid_windows_cancelled_reads_and_changed_handles_fail_before_returning_content() {
        let directory = tempfile::tempdir().unwrap();
        let files = WorkspaceFiles::open(directory.path().to_path_buf()).unwrap();
        let path = directory.path().join("sample.txt");
        fs::write(&path, "first").unwrap();
        for range in [
            TextRange {
                offset: Some(0),
                limit: None,
            },
            TextRange {
                offset: None,
                limit: Some(0),
            },
            TextRange {
                offset: None,
                limit: Some(5001),
            },
        ] {
            assert_eq!(
                read_text(&files, "sample.txt", range, Limits::default(), &signal())
                    .unwrap_err()
                    .code,
                "gateway/bad-request"
            );
        }
        let invalid = ByteRange {
            offset: Some(MAX_SAFE_INTEGER),
            length: Some(1),
        };
        assert_eq!(
            read_bytes(
                &files,
                "sample.txt",
                None,
                Some(invalid),
                Limits::default(),
                &signal()
            )
            .unwrap_err()
            .code,
            "gateway/bad-request"
        );
        let (_sender, canceled) = watch::channel(true);
        assert_eq!(
            read_text(
                &files,
                "sample.txt",
                TextRange::default(),
                Limits::default(),
                &canceled
            )
            .unwrap_err()
            .code,
            "gateway/cancelled"
        );
        let (file, before) = open(&files, &path).unwrap();
        fs::write(&path, "changed contents").unwrap();
        assert_eq!(
            unchanged(&file, &before).err().unwrap().code,
            "workspace-file/source-changed"
        );
    }
}
