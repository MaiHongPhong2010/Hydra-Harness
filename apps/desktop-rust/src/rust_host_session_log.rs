//! Access committed JSONL records and concatenated Zstandard session logs.

use cap_std::{
    ambient_authority,
    fs::{Dir, File, OpenOptions},
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashSet,
    fmt::Write as _,
    io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};

pub(super) const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;
const MAX_HEADER_BYTES: u64 = 1024 * 1024;

#[derive(Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Header {
    #[serde(rename = "type")]
    kind: String,
    version: u64,
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    pub created_at: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_session: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_preset: Option<String>,
    delegation_depth: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    seed_length: Option<u64>,
}

impl Header {
    pub fn new(id: String, cwd: String, created_at: u64) -> Self {
        Self {
            kind: "session".into(),
            version: 0,
            id,
            cwd: Some(cwd),
            created_at,
            parent_session: None,
            origin: None,
            agent_preset: None,
            delegation_depth: 0,
            seed_length: None,
        }
    }
}

pub(super) struct Artifact {
    path: PathBuf,
    compressed: bool,
    pub header: Header,
    pub size: u64,
}

pub(super) struct Store {
    root: Option<Dir>,
}

pub(super) struct Writer {
    file: File,
    offset: u64,
    seq: u64,
    failed: bool,
}

impl Writer {
    pub fn append(&mut self, time: u64, rows: &[(&str, Value, Value)]) -> io::Result<Vec<Value>> {
        if self.failed || self.file.metadata()?.len() != self.offset {
            return Err(invalid("session transcript changed or needs repair"));
        }
        let events = rows
            .iter()
            .enumerate()
            .map(|(index, (kind, data, extra))| {
                let mut event =
                    json!({"type":kind,"data":data,"seq":self.seq + index as u64,"time":time});
                if let Some(fields) = extra.as_object() {
                    event.as_object_mut().unwrap().extend(fields.clone());
                }
                event
            })
            .collect::<Vec<_>>();
        let bytes = encode_frame(&events)?;
        if let Err(error) = self
            .file
            .write_all(&bytes)
            .and_then(|()| self.file.sync_all())
        {
            let rollback = self
                .file
                .set_len(self.offset)
                .and_then(|()| self.file.sync_all())
                .and_then(|()| self.file.seek(SeekFrom::Start(self.offset)));
            self.failed = rollback.is_err();
            return Err(error);
        }
        self.offset += bytes.len() as u64;
        self.seq += events.len() as u64;
        Ok(events)
    }

    pub fn next_seq(&self) -> u64 {
        self.seq
    }
}

fn encode_frame(records: &[impl Serialize]) -> io::Result<Vec<u8>> {
    let mut encoder = zstd::stream::write::Encoder::new(Vec::new(), 0)?;
    encoder.include_checksum(true)?;
    for record in records {
        serde_json::to_writer(&mut encoder, record)?;
        encoder.write_all(b"\n")?;
    }
    encoder.finish()
}

impl Store {
    pub fn open(profile: &Path) -> io::Result<Self> {
        let profile = Dir::open_ambient_dir(profile, ambient_authority())?;
        let root = match profile.open_dir("sessions") {
            Ok(dir) => Some(dir),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        Ok(Self { root })
    }

    pub fn artifacts(&self, requested: Option<&str>) -> io::Result<Vec<Artifact>> {
        let Some(root) = &self.root else {
            return Ok(Vec::new());
        };
        let requested_segment = requested.map(encode_segment);
        let mut ids = HashSet::new();
        let mut artifacts = Vec::new();
        for project in root.entries()? {
            let project = project?;
            if !project.file_type()?.is_dir() {
                continue;
            }
            let project_name = project.file_name();
            for session in project.open_dir()?.entries()? {
                let session = session?;
                let file_type = session.file_type()?;
                if !file_type.is_dir() {
                    let name = session.file_name();
                    if file_type.is_file()
                        && name.to_str().is_some_and(|name| {
                            name.ends_with(".jsonl") || name.ends_with(".jsonl.zstd")
                        })
                    {
                        return Err(invalid("obsolete flat session log layout"));
                    }
                    continue;
                }
                let session_name = session.file_name();
                if requested_segment
                    .as_ref()
                    .is_some_and(|name| !segment_matches(&session_name, name))
                {
                    continue;
                }
                let directory = session.open_dir()?;
                let raw = artifact_size(&directory, "session.jsonl")?;
                let zstd = artifact_size(&directory, "session.jsonl.zstd")?;
                let (name, compressed, size) = match (raw, zstd) {
                    (None, None) => continue,
                    (Some(size), None) => ("session.jsonl", false, size),
                    (None, Some(size)) => ("session.jsonl.zstd", true, size),
                    (Some(_), Some(_)) => {
                        return Err(invalid("more than one transcript stores this session"))
                    }
                };
                let header = read_header(directory.open(name)?, compressed)?;
                let path = PathBuf::from(&project_name).join(&session_name).join(name);
                let expected_project = header
                    .cwd
                    .as_deref()
                    .map_or_else(|| "_no-cwd".into(), project_key);
                let expected = PathBuf::from(expected_project)
                    .join(encode_segment(&header.id))
                    .join(name);
                if path != expected && root.canonicalize(&path)? != root.canonicalize(expected)? {
                    return Err(invalid(
                        "session header does not identify the transcript path",
                    ));
                }
                if requested.is_some_and(|id| id != header.id) {
                    continue;
                }
                if !ids.insert(header.id.clone()) {
                    return Err(invalid("duplicate session id"));
                }
                artifacts.push(Artifact {
                    path,
                    compressed,
                    header,
                    size,
                });
            }
        }
        Ok(artifacts)
    }

    pub fn read(&self, artifact: &Artifact) -> io::Result<Vec<Value>> {
        let file = self
            .root
            .as_ref()
            .ok_or_else(|| invalid("session store unavailable"))?
            .open(&artifact.path)?;
        let identity = file.try_clone()?;
        let before = file.metadata()?;
        let mut reader: Box<dyn BufRead> = if artifact.compressed {
            Box::new(BufReader::new(zstd::stream::read::Decoder::new(
                file.take(before.len()),
            )?))
        } else {
            Box::new(BufReader::new(file.take(before.len())))
        };
        if header_line(&mut reader)? != artifact.header {
            return Err(invalid("session changed during inspection"));
        }
        let mut events = Vec::new();
        let mut line = Vec::new();
        loop {
            line.clear();
            if reader.read_until(b'\n', &mut line)? == 0 {
                break;
            }
            if !line.ends_with(b"\n") {
                return Err(invalid("session transcript has an incomplete record"));
            }
            let row = serde_json::from_slice::<Value>(&line)?;
            super::session_events::append_record(row, &mut events)?;
        }
        let after = identity.metadata()?;
        if before.len() != after.len() || before.modified()? != after.modified()? {
            return Err(invalid("session changed during inspection"));
        }
        Ok(events)
    }

    pub fn create_with(
        &self,
        header: &Header,
        time: u64,
        rows: &[(&str, Value, Value)],
    ) -> io::Result<(Writer, Vec<Value>)> {
        let root = self
            .root
            .as_ref()
            .ok_or_else(|| invalid("session store unavailable"))?;
        let cwd = header
            .cwd
            .as_deref()
            .ok_or_else(|| invalid("missing session working directory"))?;
        let path = PathBuf::from(project_key(cwd)).join(encode_segment(&header.id));
        root.create_dir_all(&path)?;
        let dir = root.open_dir(&path)?;
        let temporary = format!(".{}.tmp", uuid::Uuid::new_v4().simple());
        let file = dir.open_with(
            &temporary,
            OpenOptions::new().read(true).write(true).create_new(true),
        )?;
        let result = (|| {
            let bytes = encode_frame(std::slice::from_ref(header))?;
            let mut writer = Writer {
                file,
                offset: bytes.len() as u64,
                seq: 0,
                failed: false,
            };
            writer.file.write_all(&bytes)?;
            let events = writer.append(time, rows)?;
            dir.hard_link(&temporary, &dir, "session.jsonl.zstd")?;
            #[cfg(unix)]
            dir.try_clone()?.into_std_file().sync_all()?;
            Ok((writer, events))
        })();
        // A stale temp file is never a discoverable transcript.
        let _ = dir.remove_file(temporary);
        result
    }

    pub fn resume_writer(&self, artifact: &Artifact, seq: u64) -> io::Result<Writer> {
        if !artifact.compressed {
            return Err(invalid("Rust chat writes require a Zstandard transcript"));
        }
        let root = self
            .root
            .as_ref()
            .ok_or_else(|| invalid("session store unavailable"))?;
        let mut file = root.open_with(&artifact.path, OpenOptions::new().read(true).write(true))?;
        if file.seek(SeekFrom::End(0))? != artifact.size {
            return Err(invalid("session changed before resuming its writer"));
        }
        Ok(Writer {
            file,
            offset: artifact.size,
            seq,
            failed: false,
        })
    }
}

fn artifact_size(directory: &Dir, name: &str) -> io::Result<Option<u64>> {
    match directory.symlink_metadata(name) {
        Ok(metadata) if metadata.is_file() => Ok(Some(metadata.len())),
        Ok(_) => Err(invalid("session transcript must be a regular file")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn read_header(file: File, compressed: bool) -> io::Result<Header> {
    if !compressed {
        return header_line(&mut BufReader::new(file));
    }
    let mut decoder = zstd::stream::read::Decoder::new(file)?.single_frame();
    let mut bytes = Vec::new();
    decoder
        .by_ref()
        .take(MAX_HEADER_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_HEADER_BYTES
        || bytes.iter().position(|byte| *byte == b'\n') != bytes.len().checked_sub(1)
    {
        return Err(invalid(
            "Zstandard header frame must contain exactly one session header",
        ));
    }
    header_line(&mut bytes.as_slice())
}

fn header_line(reader: &mut dyn BufRead) -> io::Result<Header> {
    let mut line = Vec::new();
    reader
        .take(MAX_HEADER_BYTES + 1)
        .read_until(b'\n', &mut line)?;
    if !line.ends_with(b"\n") || line.len() as u64 > MAX_HEADER_BYTES {
        return Err(invalid("missing or oversized session header"));
    }
    let record: Value = serde_json::from_slice(&line)?;
    if record.get("sandboxMode").is_some() || record.get("approvalPolicy").is_some() {
        return Err(invalid("session header uses retired policy fields"));
    }
    let header: Header = serde_json::from_value(record)?;
    if header.kind != "session"
        || header.version != 0
        || header.id.is_empty()
        || header.cwd.as_deref() == Some("")
        || header.created_at > MAX_SAFE_INTEGER
        || header.delegation_depth > MAX_SAFE_INTEGER
        || header
            .origin
            .as_deref()
            .is_some_and(|origin| origin != "subagent")
    {
        return Err(invalid("invalid or unsupported session header"));
    }
    Ok(header)
}

fn segment_matches(name: &std::ffi::OsStr, requested: &str) -> bool {
    name.to_str().is_some_and(|name| {
        name == requested || (cfg!(windows) && name.eq_ignore_ascii_case(requested))
    })
}

fn write_unit(encoded: &mut String, unit: u16) {
    if char::from_u32(u32::from(unit))
        .is_some_and(|ch| ch.is_ascii_alphanumeric() || "._-".contains(ch))
    {
        encoded.push(char::from(unit as u8));
    } else {
        write!(encoded, "~{unit:04X}").expect("writing to a String succeeds");
    }
}

fn encode_segment(id: &str) -> String {
    match id {
        "." => "~002E".into(),
        ".." => "~002E~002E".into(),
        id => {
            let mut encoded = String::new();
            for unit in id.encode_utf16() {
                write_unit(&mut encoded, unit)
            }
            encoded
        }
    }
}

fn project_key(cwd: &str) -> String {
    let mut readable = String::new();
    let mut in_separator = false;
    for unit in cwd.encode_utf16() {
        let separator = matches!(unit, 47 | 58 | 92);
        if separator {
            if !in_separator {
                readable.push('-')
            }
        } else {
            write_unit(&mut readable, unit);
        }
        in_separator = separator;
    }
    let slug = readable.trim_start_matches('-');
    let slug = if slug.is_empty() {
        "root"
    } else {
        &slug[..slug.len().min(251)]
    };
    format!("--{slug}--")
}

pub(super) fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
