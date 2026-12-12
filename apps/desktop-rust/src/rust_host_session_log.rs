//! Access committed JSONL records and concatenated Zstandard session logs.

use cap_std::{
    ambient_authority,
    fs::{Dir, File, OpenOptions},
    time::SystemTime,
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

#[derive(Clone, Deserialize, PartialEq, Serialize)]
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
    pub fn format_version(&self) -> u64 {
        self.version
    }

    pub fn seed_length(&self) -> u64 {
        self.seed_length.unwrap_or(0)
    }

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

    pub fn child(
        id: String,
        cwd: String,
        created_at: u64,
        parent_session: String,
        agent_preset: Option<String>,
        delegation_depth: u64,
        seed_length: u64,
        origin: Option<String>,
    ) -> Self {
        let mut header = Self::new(id, cwd, created_at);
        header.parent_session = Some(parent_session);
        header.agent_preset = agent_preset;
        header.delegation_depth = delegation_depth;
        header.seed_length = Some(seed_length);
        header.origin = origin;
        header
    }

    pub fn delegation_depth(&self) -> u64 {
        self.delegation_depth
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

pub(super) struct StoredTranscript {
    pub events: Vec<Value>,
    pub context: super::context::Context,
    pub subagent: bool,
    committed_bytes: u64,
    modified: SystemTime,
}

/// An independently opened, committed log prefix; later appends cannot extend its read.
pub(super) struct ReadSnapshot {
    file: File,
    artifact: Artifact,
}

impl ReadSnapshot {
    pub fn read(mut self) -> io::Result<Vec<Value>> {
        read_events(&mut self.file, &self.artifact, self.artifact.size)
    }

    /// Decode a fixed physical prefix without rewriting JSON text; stop when the consumer cancels.
    pub fn raw_cancellable(mut self, cancelled: impl Fn() -> bool) -> io::Result<Vec<u8>> {
        self.file.seek(SeekFrom::Start(0))?;
        let mut reader: Box<dyn Read> = if self.artifact.compressed {
            Box::new(zstd::stream::read::Decoder::new(
                self.file.take(self.artifact.size),
            )?)
        } else {
            Box::new(self.file.take(self.artifact.size))
        };
        let mut bytes = Vec::new();
        let mut buffer = [0_u8; 64 * 1024];
        loop {
            if cancelled() {
                return Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "session export was cancelled",
                ));
            }
            let count = reader.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            bytes.extend_from_slice(&buffer[..count]);
        }
        if header_line(&mut bytes.as_slice())? != self.artifact.header {
            return Err(invalid("session identity changed before raw export"));
        }
        Ok(bytes)
    }
}

pub(super) struct Writer {
    file: File,
    offset: u64,
    seq: u64,
    failed: bool,
    pub context: super::context::Context,
    pub top_level: bool,
}

impl Writer {
    pub fn append(&mut self, time: u64, rows: &[(&str, Value, Value)]) -> io::Result<Vec<Value>> {
        self.append_frame(time, rows, None)
    }

    /// Validate the whole selected transcript before committing a version mutation.
    pub fn append_replaying(
        &mut self,
        time: u64,
        rows: &[(&str, Value, Value)],
        prior: &[Value],
    ) -> io::Result<Vec<Value>> {
        if prior.len() as u64 != self.seq {
            return Err(invalid("session replay prefix changed before append"));
        }
        self.append_frame(time, rows, Some(prior))
    }

    fn append_frame(
        &mut self,
        time: u64,
        rows: &[(&str, Value, Value)],
        prior: Option<&[Value]>,
    ) -> io::Result<Vec<Value>> {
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
        let prepared = if let Some(prior) = prior {
            let mut all = Vec::with_capacity(prior.len() + events.len());
            all.extend_from_slice(prior);
            all.extend_from_slice(&events);
            Some(super::context::Prepared::Full(Box::new(
                self.context.replay_same_session(&all)?,
            )))
        } else if self.seq == 0
            && events.iter().any(|event| {
                matches!(
                    event["type"].as_str(),
                    Some("session/version" | "session/version-selected")
                )
            })
        {
            Some(super::context::Prepared::Full(Box::new(
                self.context.replay_same_session(&events)?,
            )))
        } else {
            self.context.prepare(&events)?
        };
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
        if let Some(context) = prepared {
            self.context.apply(context);
        }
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

    /// Remove one header-identified private session tree without traversing reparse points.
    pub fn delete_session(&self, profile: &Path, id: &str) -> io::Result<()> {
        if self.root.is_none() {
            return Ok(());
        }
        let root = profile.join("sessions");
        let files = hydra_desktop_rust::files::WorkspaceFiles::open(root.clone())?;
        let Some(artifact) = self.artifacts(Some(id))?.pop() else {
            return Ok(());
        };
        let limit = usize::try_from(artifact.size)
            .map_err(|_| invalid("session transcript is too large"))?;
        let snapshot = files
            .snapshot(&root.join(&artifact.path), limit)?
            .ok_or_else(|| invalid("session changed before deletion"))?;
        if snapshot.bytes.len() as u64 != artifact.size {
            return Err(invalid("session changed before deletion"));
        }
        let bytes = std::io::Cursor::new(snapshot.bytes);
        let mut reader: Box<dyn BufRead> = if artifact.compressed {
            Box::new(BufReader::new(
                zstd::stream::read::Decoder::new(bytes)?.single_frame(),
            ))
        } else {
            Box::new(BufReader::new(bytes))
        };
        if header_line(&mut reader)? != artifact.header {
            return Err(invalid("session identity changed before deletion"));
        }
        let directory = artifact
            .path
            .parent()
            .ok_or_else(|| invalid("session directory unavailable"))?;
        files.delete(&root.join(directory))
    }

    pub fn read_only(&self, artifact: &Artifact) -> io::Result<StoredTranscript> {
        self.read_transcript(artifact, false)
    }

    /// Inspect committed frames under the caller's exclusive profile lease; validate writability before resuming.
    pub fn read_owned(&self, artifact: &Artifact) -> io::Result<StoredTranscript> {
        self.read_transcript(artifact, true)
    }

    /// Capture under the writer coordinator, then read without holding that coordinator.
    pub fn snapshot(&self, artifact: Artifact) -> io::Result<ReadSnapshot> {
        let file = self
            .root
            .as_ref()
            .ok_or_else(|| invalid("session store unavailable"))?
            .open(&artifact.path)?;
        if file.metadata()?.len() != artifact.size {
            return Err(invalid("session changed during snapshot capture"));
        }
        Ok(ReadSnapshot { file, artifact })
    }

    fn read_transcript(&self, artifact: &Artifact, recover: bool) -> io::Result<StoredTranscript> {
        let mut file = self
            .root
            .as_ref()
            .ok_or_else(|| invalid("session store unavailable"))?
            .open(&artifact.path)?;
        let before = file.metadata()?;
        let modified = before.modified()?;
        if before.len() != artifact.size {
            return Err(invalid("session changed during inspection"));
        }
        let mut committed_bytes = before.len();
        let events = match read_events(&mut file, artifact, committed_bytes) {
            Ok(events) => events,
            Err(error) if recover && artifact.compressed => {
                let Some(prefix) = incomplete_frame_start(&mut file, committed_bytes)? else {
                    return Err(error);
                };
                let events = read_events(&mut file, artifact, prefix)?;
                committed_bytes = prefix;
                events
            }
            Err(error) => return Err(error),
        };
        let after = file.metadata()?;
        if before.len() != after.len() || modified != after.modified()? {
            return Err(invalid("session changed during inspection"));
        }
        let context = super::context::Context::replay_for_session(&artifact.header, &events)?;
        Ok(StoredTranscript {
            events,
            context,
            subagent: artifact.header.origin.as_deref() == Some("subagent"),
            committed_bytes,
            modified,
        })
    }

    pub fn create_with(
        &self,
        header: &Header,
        time: u64,
        rows: &[(&str, Value, Value)],
    ) -> io::Result<(Writer, Vec<Value>)> {
        self.create_seeded(header, time, &[], rows)
    }

    /// Publish an exact immutable event prefix and its first owned frame together.
    pub fn create_seeded(
        &self,
        header: &Header,
        time: u64,
        seed: &[Value],
        rows: &[(&str, Value, Value)],
    ) -> io::Result<(Writer, Vec<Value>)> {
        let mut checked = Vec::with_capacity(seed.len());
        for event in seed {
            super::session_events::append_record(event.clone(), &mut checked)?;
        }
        if checked != seed || header.seed_length() > (seed.len() + rows.len()) as u64 {
            return Err(invalid("invalid session seed prefix"));
        }
        let context = super::context::Context::replay_for_session(header, seed)?;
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
            let mut bytes = encode_frame(std::slice::from_ref(header))?;
            if !seed.is_empty() {
                bytes.extend(encode_frame(seed)?);
            }
            let mut writer = Writer {
                file,
                offset: bytes.len() as u64,
                seq: seed.len() as u64,
                failed: false,
                context,
                top_level: header.origin.is_none() && header.delegation_depth == 0,
            };
            writer.file.write_all(&bytes)?;
            let events = writer.append_replaying(time, rows, seed)?;
            dir.hard_link(&temporary, &dir, "session.jsonl.zstd")?;
            #[cfg(unix)]
            dir.try_clone()?.into_std_file().sync_all()?;
            Ok((writer, events))
        })();
        // A stale temp file is never a discoverable transcript.
        let _ = dir.remove_file(temporary);
        result
    }

    pub fn resume_writer(
        &self,
        artifact: &Artifact,
        transcript: &StoredTranscript,
    ) -> io::Result<Writer> {
        let context = transcript.context.clone();
        if !artifact.compressed {
            return Err(invalid("Rust chat writes require a Zstandard transcript"));
        }
        let root = self
            .root
            .as_ref()
            .ok_or_else(|| invalid("session store unavailable"))?;
        let mut file = root.open_with(&artifact.path, OpenOptions::new().read(true).write(true))?;
        let current = file.metadata()?;
        if current.len() != artifact.size || current.modified()? != transcript.modified {
            return Err(invalid("session changed before resuming its writer"));
        }
        if transcript.committed_bytes < artifact.size {
            file.set_len(transcript.committed_bytes)?;
            file.sync_all()?;
        }
        file.seek(SeekFrom::Start(transcript.committed_bytes))?;
        Ok(Writer {
            file,
            offset: transcript.committed_bytes,
            seq: transcript.events.len() as u64,
            context,
            failed: false,
            top_level: artifact.header.origin.is_none() && artifact.header.delegation_depth == 0,
        })
    }
}

fn read_events(file: &mut File, artifact: &Artifact, length: u64) -> io::Result<Vec<Value>> {
    file.seek(SeekFrom::Start(0))?;
    let mut reader: Box<dyn BufRead + '_> = if artifact.compressed {
        Box::new(BufReader::new(zstd::stream::read::Decoder::new(
            file.take(length),
        )?))
    } else {
        Box::new(BufReader::new(file.take(length)))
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
    Ok(events)
}

/// Identify EOF inside a standard frame while rejecting invalid complete frame structure.
fn incomplete_frame_start(file: &mut File, length: u64) -> io::Result<Option<u64>> {
    const MAGIC: [u8; 4] = 0xFD2FB528_u32.to_le_bytes();
    file.seek(SeekFrom::Start(0))?;
    let mut offset = 0_u64;
    while offset < length {
        let start = offset;
        let result = (|| {
            let mut magic = [0; 4];
            let available = (length - offset).min(4) as usize;
            file.read_exact(&mut magic[..available])?;
            if magic[..available] != MAGIC[..available] {
                return Err(invalid("invalid Zstandard frame magic"));
            }
            if available < 4 {
                return Err(torn());
            }
            offset += 4;
            let mut descriptor = [0];
            frame_read(file, &mut offset, length, &mut descriptor)?;
            let descriptor = descriptor[0];
            if descriptor & 0x18 != 0 {
                return Err(invalid("reserved Zstandard frame descriptor bit"));
            }
            let single_segment = descriptor & 0x20 != 0;
            let dictionary_bytes = [0, 1, 2, 4][usize::from(descriptor & 3)];
            let content_size = match descriptor >> 6 {
                0 => u64::from(single_segment),
                flag => 1 << flag,
            };
            frame_skip(
                file,
                &mut offset,
                length,
                u64::from(!single_segment) + dictionary_bytes + content_size,
            )?;
            loop {
                let mut header = [0; 4];
                frame_read(file, &mut offset, length, &mut header[..3])?;
                let header = u32::from_le_bytes(header);
                let block_size = header >> 3;
                if block_size > 128 * 1024 {
                    return Err(invalid("oversized Zstandard block"));
                }
                let payload = match (header >> 1) & 3 {
                    0 | 2 => u64::from(block_size),
                    1 => 1,
                    _ => return Err(invalid("reserved Zstandard block type")),
                };
                frame_skip(file, &mut offset, length, payload)?;
                if header & 1 != 0 {
                    break;
                }
            }
            if descriptor & 4 != 0 {
                frame_skip(file, &mut offset, length, 4)?;
            }
            Ok(())
        })();
        match result {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(Some(start)),
            Err(error) => return Err(error),
        }
    }
    Ok(None)
}

fn frame_read(file: &mut File, offset: &mut u64, length: u64, bytes: &mut [u8]) -> io::Result<()> {
    if length - *offset < bytes.len() as u64 {
        return Err(torn());
    }
    file.read_exact(bytes)?;
    *offset += bytes.len() as u64;
    Ok(())
}

fn frame_skip(file: &mut File, offset: &mut u64, length: u64, bytes: u64) -> io::Result<()> {
    if length - *offset < bytes {
        return Err(torn());
    }
    *offset += bytes;
    file.seek(SeekFrom::Start(*offset))?;
    Ok(())
}

fn torn() -> io::Error {
    io::Error::new(io::ErrorKind::UnexpectedEof, "incomplete Zstandard frame")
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
