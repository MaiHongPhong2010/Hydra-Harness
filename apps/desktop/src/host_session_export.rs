//! Incremental ZIP downloads of exact stored transcript bytes and their referenced media.

use http_body_util::{combinators::UnsyncBoxBody, BodyExt, Full};
use hyper::{
    body::{Body as HttpBody, Bytes, Frame},
    header, Response, StatusCode,
};
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashSet},
    io::{self, Write},
    path::{Path, PathBuf},
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll},
};
use tokio::{
    sync::{mpsc, watch, Notify, OwnedSemaphorePermit, Semaphore},
    task::JoinHandle,
};
use zip::{write::SimpleFileOptions, CompressionMethod, ZipWriter};

use super::{
    attachments::{self, MediaReference, Reference},
    file_store::FileReference,
    session_log::{ReadSnapshot, Store},
};

pub(super) type Body = UnsyncBoxBody<Bytes, io::Error>;
pub(super) const DEFAULT_COMPRESSION: u8 = 6;
const CHUNK_BYTES: usize = 64 * 1024;

pub(super) struct Query {
    pub session_id: String,
    pub include_descendants: bool,
}

impl Query {
    pub fn parse(query: Option<&str>) -> Option<Self> {
        let url = reqwest::Url::parse(&format!("http://localhost/?{}", query?)).ok()?;
        let fields: BTreeMap<_, _> = url.query_pairs().into_owned().collect();
        let session_id = fields.get("sessionId").filter(|id| !id.is_empty())?.clone();
        let include_descendants = match fields.get("includeDescendants").map(String::as_str) {
            None | Some("false") => false,
            Some("true") => true,
            _ => return None,
        };
        Some(Self {
            session_id,
            include_descendants,
        })
    }
}

struct Log {
    name: String,
    snapshot: ReadSnapshot,
}

pub(super) struct Prepared {
    profile: PathBuf,
    filename: String,
    root: Vec<u8>,
    descendants: Vec<Log>,
    _owner: Arc<std::fs::File>,
    lease: Lease,
}

pub(super) struct Captured {
    profile: PathBuf,
    filename: String,
    root: ReadSnapshot,
    descendants: Vec<Log>,
    owner: Arc<std::fs::File>,
    lease: Lease,
}

pub(super) struct Lease {
    permit: Option<OwnedSemaphorePermit>,
    cancel: watch::Receiver<bool>,
    released: Arc<Notify>,
}

impl Drop for Lease {
    fn drop(&mut self) {
        drop(self.permit.take());
        self.released.notify_waiters();
    }
}

pub(super) struct Runtime {
    semaphore: Arc<Semaphore>,
    maximum: usize,
    released: Arc<Notify>,
    cancel: watch::Sender<bool>,
    tasks: Mutex<Vec<JoinHandle<()>>>,
}

impl Runtime {
    pub fn new(maximum: usize) -> Self {
        Self {
            semaphore: Arc::new(Semaphore::new(maximum)),
            maximum,
            released: Arc::new(Notify::new()),
            cancel: watch::channel(false).0,
            tasks: Mutex::new(Vec::new()),
        }
    }

    /// Reserve bounded preparation and streaming capacity before opening session artifacts.
    pub async fn admit(&self) -> io::Result<Lease> {
        let mut cancel = self.cancel.subscribe();
        let permit = tokio::select! {
            biased;
            _ = cancel.wait_for(|value| *value) => return Err(cancelled()),
            permit = Arc::clone(&self.semaphore).acquire_owned() => permit.map_err(|_| cancelled())?,
        };
        Ok(Lease {
            permit: Some(permit),
            cancel,
            released: Arc::clone(&self.released),
        })
    }

    /// Cancel blocked writes and preparation, then wait for all retained profile leases.
    pub async fn shutdown(&self) {
        let tasks = {
            let mut tasks = self.tasks.lock().unwrap();
            self.cancel.send_replace(true);
            self.semaphore.close();
            std::mem::take(&mut *tasks)
        };
        for task in tasks {
            let _ = task.await;
        }
        loop {
            let notified = self.released.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.semaphore.available_permits() == self.maximum {
                break;
            }
            notified.await;
        }
    }
}

/// Capture log lengths while the caller holds the Chat writer coordinator.
/// Root decoding happens before headers are sent. Descendants decode only during body production.
pub(super) fn capture(
    profile: &Path,
    query: &Query,
    owner: Arc<std::fs::File>,
    lease: Lease,
) -> io::Result<Option<Captured>> {
    let store = Store::open(profile)?;
    let Some(root) = store.artifacts(Some(&query.session_id))?.pop() else {
        return Ok(None);
    };
    let root = store.snapshot(root)?;
    let mut descendants = Vec::new();
    if query.include_descendants {
        let mut artifacts = store.artifacts(None)?;
        artifacts.sort_by(|left, right| {
            left.header
                .created_at
                .cmp(&right.header.created_at)
                .then_with(|| left.header.id.cmp(&right.header.id))
        });
        let mut children = BTreeMap::<String, Vec<_>>::new();
        for artifact in artifacts {
            if let Some(parent) = artifact.header.parent_session.clone() {
                children.entry(parent).or_default().push(artifact);
            }
        }
        let mut seen = HashSet::from([query.session_id.clone()]);
        let mut pending = children.remove(&query.session_id).unwrap_or_default();
        pending.reverse();
        while let Some(artifact) = pending.pop() {
            let id = artifact.header.id.clone();
            if !seen.insert(id.clone()) {
                return Err(io::Error::other("session lineage contains a cycle"));
            }
            let name = format!("subagents/{}/session.jsonl", safe_segment(&id));
            descendants.push(Log {
                name,
                snapshot: store.snapshot(artifact)?,
            });
            let mut next = children.remove(&id).unwrap_or_default();
            next.reverse();
            pending.extend(next);
        }
    }
    Ok(Some(Captured {
        profile: profile.to_owned(),
        filename: format!("hydra-session-{}.zip", safe_segment(&query.session_id)),
        root,
        descendants,
        owner,
        lease,
    }))
}

impl Captured {
    /// Decode the preflight root outside the Chat writer coordinator.
    pub fn prepare(self) -> io::Result<Prepared> {
        let root = self.root.raw_cancellable(|| *self.lease.cancel.borrow())?;
        Ok(Prepared {
            profile: self.profile,
            filename: self.filename,
            root,
            descendants: self.descendants,
            _owner: self.owner,
            lease: self.lease,
        })
    }
}

impl Prepared {
    /// Build a body whose cancellation drops the receiver and releases a blocked producer.
    pub fn response(self, head: bool, compression: u8, runtime: &Runtime) -> Response<Body> {
        if compression > 9 {
            return empty(StatusCode::INTERNAL_SERVER_ERROR);
        }
        let mut response = empty(StatusCode::OK);
        response.headers_mut().insert(
            header::CONTENT_TYPE,
            header::HeaderValue::from_static("application/zip"),
        );
        response.headers_mut().insert(
            header::CONTENT_DISPOSITION,
            header::HeaderValue::from_str(&format!("attachment; filename=\"{}\"", self.filename))
                .expect("sanitized archive filename"),
        );
        response.headers_mut().insert(
            header::CACHE_CONTROL,
            header::HeaderValue::from_static("no-store"),
        );
        if !head {
            let mut tasks = runtime.tasks.lock().unwrap();
            if *runtime.cancel.borrow() {
                return empty(StatusCode::SERVICE_UNAVAILABLE);
            }
            let (sender, receiver) = mpsc::channel(1);
            tasks.retain(|task| !task.is_finished());
            let mut cancel = self.lease.cancel.clone();
            tasks.push(tokio::task::spawn_blocking(move || {
                let result = self.write_zip(sender.clone(), compression);
                if let Err(error) = result {
                    tokio::runtime::Handle::current().block_on(async {
                        tokio::select! {
                            biased;
                            _ = cancel.wait_for(|value| *value) => {},
                            _ = sender.send(Err(error)) => {},
                        }
                    });
                }
            }));
            *response.body_mut() = ZipBody { receiver }.boxed_unsync();
        }
        response
    }

    fn write_zip(self, sender: mpsc::Sender<io::Result<Bytes>>, compression: u8) -> io::Result<()> {
        let output = ChannelWriter {
            sender: sender.clone(),
            cancel: self.lease.cancel.clone(),
        };
        let mut zip = ZipWriter::new_stream(output);
        let options = SimpleFileOptions::default().large_file(true);
        let options = if compression == 0 {
            options.compression_method(CompressionMethod::Stored)
        } else {
            options
                .compression_method(CompressionMethod::Deflated)
                .compression_level(Some(i64::from(compression)))
        };
        let mut media = BTreeMap::new();
        remember_media(&self.root, &mut media)?;
        zip.start_file("session.jsonl", options)?;
        zip.write_all(&self.root)?;
        drop(self.root);
        for log in self.descendants {
            if sender.is_closed() || *self.lease.cancel.borrow() {
                return Err(cancelled());
            }
            let raw = log
                .snapshot
                .raw_cancellable(|| sender.is_closed() || *self.lease.cancel.borrow())?;
            remember_media(&raw, &mut media)?;
            zip.start_file(log.name, options)?;
            zip.write_all(&raw)?;
        }
        for (name, reference) in media {
            if sender.is_closed() || *self.lease.cancel.borrow() {
                return Err(cancelled());
            }
            zip.start_file(name, options)?;
            match reference {
                ArchivedMedia::Image(reference) => reference
                    .write_archive(&self.profile, &mut zip)
                    .map_err(io::Error::other)?,
                ArchivedMedia::File(reference) => attachments::write_archived_file(
                    &self.profile,
                    &reference.attachment_id,
                    &reference.name,
                    usize::try_from(reference.bytes).map_err(io::Error::other)?,
                    &mut zip,
                )
                .map_err(io::Error::other)?,
            }
        }
        zip.finish()?;
        Ok(())
    }
}

pub(super) fn empty(status: StatusCode) -> Response<Body> {
    Response::builder()
        .status(status)
        .body(full(Bytes::new()))
        .expect("valid response status")
}

pub(super) fn full(bytes: Bytes) -> Body {
    Full::new(bytes)
        .map_err(|never| match never {})
        .boxed_unsync()
}

struct ZipBody {
    receiver: mpsc::Receiver<io::Result<Bytes>>,
}

impl HttpBody for ZipBody {
    type Data = Bytes;
    type Error = io::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, io::Error>>> {
        self.receiver
            .poll_recv(context)
            .map(|next| next.map(|chunk| chunk.map(Frame::data)))
    }
}

struct ChannelWriter {
    sender: mpsc::Sender<io::Result<Bytes>>,
    cancel: watch::Receiver<bool>,
}

impl Write for ChannelWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        for chunk in bytes.chunks(CHUNK_BYTES) {
            tokio::runtime::Handle::current().block_on(async {
                tokio::select! {
                    biased;
                    _ = self.cancel.wait_for(|value| *value) => Err(cancelled()),
                    permit = self.sender.reserve() => {
                        permit.map_err(|_| cancelled())?.send(Ok(Bytes::copy_from_slice(chunk)));
                        Ok(())
                    }
                }
            })?;
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        if self.sender.is_closed() || *self.cancel.borrow() {
            Err(cancelled())
        } else {
            Ok(())
        }
    }
}

fn cancelled() -> io::Error {
    io::Error::new(io::ErrorKind::BrokenPipe, "session export was cancelled")
}

enum ArchivedMedia {
    Image(MediaReference),
    File(FileReference),
}

fn remember_media(raw: &[u8], references: &mut BTreeMap<String, ArchivedMedia>) -> io::Result<()> {
    for line in raw.split(|byte| *byte == b'\n') {
        let Ok(event) = serde_json::from_slice::<Value>(line) else {
            continue;
        };
        let data = &event["data"];
        let mut pending = vec![&data["content"], &data["message"]["content"]];
        if let Some(inserted) = data["inserted"].as_array() {
            pending.extend(inserted.iter().map(|message| &message["content"]));
        }
        if data["chunk"]["type"] == "block-end" {
            remember_block(&data["chunk"]["block"], references)?;
        }
        if event["type"] == "tool/result" {
            let meta = &data["meta"];
            let (field, image) = match meta["kind"].as_str() {
                Some("tool-images") => ("images", true),
                Some("tool-videos") => ("videos", false),
                _ => ("", false),
            };
            if let Some(items) = meta[field].as_array() {
                for reference in items {
                    remember_reference(reference, image, references)?;
                }
            }
        }
        while let Some(content) = pending.pop() {
            if let Some(blocks) = content.as_array() {
                for block in blocks {
                    remember_block(block, references)?;
                    if block["content"].is_array() {
                        pending.push(&block["content"]);
                    }
                }
            }
        }
    }
    Ok(())
}

fn remember_block(
    block: &Value,
    references: &mut BTreeMap<String, ArchivedMedia>,
) -> io::Result<()> {
    match block["type"].as_str() {
        Some("image") => remember_reference(&block["attachment"], true, references),
        Some("file") => remember_reference(&block["attachment"], false, references),
        _ => Ok(()),
    }
}

fn remember_reference(
    value: &Value,
    image: bool,
    references: &mut BTreeMap<String, ArchivedMedia>,
) -> io::Result<()> {
    let (path, reference) = if image {
        let reference =
            MediaReference::Image(Reference::from_value(value).map_err(io::Error::other)?);
        let path = reference.archive_path().map_err(io::Error::other)?;
        (path, ArchivedMedia::Image(reference))
    } else {
        let reference = FileReference::from_value(value).map_err(io::Error::other)?;
        let digest =
            attachments::identifier_digest(&reference.attachment_id).map_err(io::Error::other)?;
        if matches!(
            value["mediaType"].as_str(),
            Some("video/mp4" | "video/webm")
        ) && reference.bytes == 0
        {
            return Err(io::Error::other("invalid file attachment reference"));
        }
        (
            format!("files/{}/{digest}/{}", &digest[..2], reference.name),
            ArchivedMedia::File(reference),
        )
    };
    references.insert(path, reference);
    Ok(())
}

fn safe_segment(value: &str) -> String {
    value
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || matches!(character, '_' | '-') {
                character
            } else {
                '_'
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::{
        fs,
        io::{Cursor, Read},
        time::Duration,
    };

    fn fixture() -> (tempfile::TempDir, Arc<fs::File>, Query) {
        let profile = tempfile::tempdir().unwrap();
        let owner = Arc::new(fs::File::create(profile.path().join("owner")).unwrap());
        fs::create_dir(profile.path().join("sessions")).unwrap();
        let store = Store::open(profile.path()).unwrap();
        let header =
            super::super::session_log::Header::new("archive-root".into(), "C:/archive".into(), 0);
        let _ = store
            .create_with(
                &header,
                0,
                &[(
                    "export-fixture",
                    json!({"content": "compressible text ".repeat(16000)}),
                    json!({"ignorable":true}),
                )],
            )
            .unwrap();
        (
            profile,
            owner,
            Query {
                session_id: "archive-root".into(),
                include_descendants: false,
            },
        )
    }

    #[test]
    fn query_matches_web_boolean_grammar_and_encodes_download_names() {
        assert!(Query::parse(None).is_none());
        assert!(Query::parse(Some("sessionId=&includeDescendants=true")).is_none());
        assert!(Query::parse(Some("sessionId=x&includeDescendants=1")).is_none());
        let query = Query::parse(Some("sessionId=chat%2Fone&includeDescendants=true")).unwrap();
        assert_eq!(query.session_id, "chat/one");
        assert!(query.include_descendants);
        assert_eq!(safe_segment("../../chat\r\none"), "______chat__one");
    }

    #[tokio::test]
    async fn compression_levels_preserve_original_text_and_change_zip_size() {
        let (profile, owner, query) = fixture();
        let runtime = Runtime::new(1);
        let stored = capture(
            profile.path(),
            &query,
            Arc::clone(&owner),
            runtime.admit().await.unwrap(),
        )
        .unwrap()
        .unwrap()
        .prepare()
        .unwrap()
        .response(false, 0, &runtime)
        .into_body()
        .collect()
        .await
        .unwrap()
        .to_bytes();
        let compressed = capture(
            profile.path(),
            &query,
            owner,
            runtime.admit().await.unwrap(),
        )
        .unwrap()
        .unwrap()
        .prepare()
        .unwrap()
        .response(false, 9, &runtime)
        .into_body()
        .collect()
        .await
        .unwrap()
        .to_bytes();
        assert!(compressed.len() < stored.len());
        let content = |bytes| {
            let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
            let mut contents = Vec::new();
            archive
                .by_name("session.jsonl")
                .unwrap()
                .read_to_end(&mut contents)
                .unwrap();
            contents
        };
        assert_eq!(content(&stored[..]), content(&compressed[..]));
        runtime.shutdown().await;
    }

    #[tokio::test]
    async fn dropping_the_body_unblocks_and_stops_the_bounded_producer() {
        let (sender, mut receiver) = mpsc::channel(1);
        let observer = sender.clone();
        let (_cancel, cancelled) = watch::channel(false);
        let production = tokio::task::spawn_blocking(move || {
            ChannelWriter {
                sender,
                cancel: cancelled,
            }
            .write_all(&vec![0; CHUNK_BYTES * 8])
        });
        let first = receiver.recv().await.unwrap().unwrap();
        assert_eq!(first.len(), CHUNK_BYTES);
        assert!(tokio::time::timeout(Duration::from_millis(30), async {
            while observer.capacity() != 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .is_ok());
        assert!(!production.is_finished());
        drop(receiver);
        let result = tokio::time::timeout(Duration::from_secs(2), production)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::BrokenPipe);
    }

    #[tokio::test]
    async fn shutdown_drains_a_slow_download_and_releases_preflight_capacity() {
        let (profile, owner, query) = fixture();
        let runtime = Runtime::new(1);
        let body = capture(
            profile.path(),
            &query,
            owner,
            runtime.admit().await.unwrap(),
        )
        .unwrap()
        .unwrap()
        .prepare()
        .unwrap()
        .response(false, 0, &runtime)
        .into_body();
        assert_eq!(runtime.semaphore.available_permits(), 0);
        assert!(
            tokio::time::timeout(Duration::from_millis(30), runtime.admit())
                .await
                .is_err()
        );
        tokio::time::timeout(Duration::from_secs(2), runtime.shutdown())
            .await
            .unwrap();
        assert_eq!(runtime.semaphore.available_permits(), 1);
        assert!(runtime.admit().await.is_err());
        drop(body);
    }
}
