//! Image and streamed-video admission with version-one content-addressed media reads.

use super::{
    image_normalization::{self, Dimensions},
    request_image::Config,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use cap_std::{
    ambient_authority,
    fs::{Dir, DirBuilder, OpenOptions},
};
use image::{ImageDecoder, ImageFormat, ImageReader};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fmt,
    io::{self, Cursor, Read, Seek, Write},
    path::{Path, PathBuf},
};

const ROOT: &str = "attachments/v1";
const BROWSER_ARTIFACTS: &str = "browser-artifacts";
const MAX_STORED_IMAGE_BYTES: usize = 256 * 1024 * 1024;
pub(super) const MAX_TEXT_BODY: usize = 1024 * 1024;

pub(super) fn prompt_body_limit(config: Config) -> usize {
    let image_bytes = config.max_message_image_bytes.min(
        config.max_image_bytes.saturating_mul(config.max_images_per_message),
    );
    image_bytes.div_ceil(3).saturating_mul(4)
        .saturating_add(config.max_images_per_message.saturating_mul(4096))
        .saturating_add(MAX_TEXT_BODY * 6)
}

pub(super) fn limits(config: Config) -> Value {
    json!({"maxImageBytes":config.max_image_bytes,"maxImagesPerMessage":config.max_images_per_message,
        "maxMessageImageBytes":config.max_message_image_bytes,"maxImagePixels":config.max_image_pixels,
        "maxImageDimension":config.max_image_dimension,"mediaTypes":[Mime::Png,Mime::Jpeg,Mime::Webp,Mime::Gif]})
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
pub(super) enum Mime {
    #[serde(rename = "image/png")]
    Png,
    #[serde(rename = "image/jpeg")]
    Jpeg,
    #[serde(rename = "image/webp")]
    Webp,
    #[serde(rename = "image/gif")]
    Gif,
}

impl Mime {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "image/png" => Some(Self::Png),
            "image/jpeg" => Some(Self::Jpeg),
            "image/webp" => Some(Self::Webp),
            "image/gif" => Some(Self::Gif),
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            Self::Webp => "image/webp",
            Self::Gif => "image/gif",
        }
    }

    fn from_format(format: ImageFormat) -> Option<Self> {
        match format {
            ImageFormat::Png => Some(Self::Png),
            ImageFormat::Jpeg => Some(Self::Jpeg),
            ImageFormat::WebP => Some(Self::Webp),
            ImageFormat::Gif => Some(Self::Gif),
            _ => None,
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub(super) enum PromptPart {
    Text {
        text: String,
    },
    Image {
        #[serde(rename = "mediaType")]
        media_type: Mime,
        data: String,
        name: Option<String>,
    },
    File {
        #[serde(rename = "receiptId")]
        receipt_id: String,
    },
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Reference {
    attachment_id: String,
    media_type: Mime,
    bytes: usize,
    width: u32,
    height: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    original_dimensions: Option<Dimensions>,
}

/// Immutable source bytes whose digest, length, MIME and dimensions match the durable reference.
pub(super) struct VerifiedImage {
    pub attachment_id: String,
    pub media_type: &'static str,
    pub data: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

impl Reference {
    pub fn encoded_bytes(&self) -> Result<u64, Error> {
        self.validated_digest()?;
        Ok((self.bytes as u64).div_ceil(3) * 4)
    }
}

#[derive(Clone, Copy, Deserialize, Serialize)]
enum VideoMime {
    #[serde(rename = "video/mp4")]
    Mp4,
    #[serde(rename = "video/webm")]
    Webm,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct VideoReference {
    attachment_id: String,
    media_type: VideoMime,
    bytes: usize,
    name: String,
}

/// A privately staged response. Dropping it removes the unpublished stream.
/// Publication may leave unreferenced immutable objects if later admission fails.
pub(super) struct PreparedVideo {
    files: hydra_desktop_rust::files::WorkspaceFiles,
    file: cap_std::fs::File,
    reference: VideoReference,
}

impl PreparedVideo {
    /// Stream only canonical video MIME types, enforcing the caller's byte budget.
    /// Container decoding is owned by neither the canonical nor native writer.
    pub async fn receive(
        profile: &Path,
        mut response: reqwest::Response,
        max_bytes: usize,
        cancel: &tokio::sync::watch::Receiver<bool>,
    ) -> Result<Self, Error> {
        let media_type = match response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.split(';').next())
            .map(str::trim)
        {
            Some("video/mp4") => VideoMime::Mp4,
            Some("video/webm") => VideoMime::Webm,
            _ => {
                return Err(Error(
                    "INVALID_VIDEO",
                    "Video response has an unsupported media type.",
                ))
            }
        };
        if max_bytes == 0 || max_bytes as u64 > 9_007_199_254_740_991 {
            return Err(Error(
                "INVALID_VIDEO_LIMIT",
                "Video byte limit must be a positive safe integer.",
            ));
        }
        let mut cancellation = cancel.clone();
        video_check_cancel(&cancellation)?;
        let profile = profile.to_owned();
        let (files, mut file) = tokio::task::spawn_blocking(move || {
            let files = hydra_desktop_rust::files::WorkspaceFiles::open(profile)?;
            let directory = video_directory(&files, Path::new(ROOT).join("tmp").as_path())?;
            let file = cap_tempfile::TempFile::new_anonymous(&directory)?;
            Ok::<_, io::Error>((files, file))
        })
        .await
        .map_err(|_| video_write_error())?
        .map_err(|_| video_write_error())?;
        let mut hash = Sha256::new();
        let mut bytes = 0usize;
        loop {
            let chunk = tokio::select! {
                biased;
                _ = async {
                    if cancellation.wait_for(|value| *value).await.is_err() {
                        std::future::pending::<()>().await;
                    }
                } => return Err(video_cancelled()),
                chunk = response.chunk() => chunk.map_err(|_| Error("VIDEO_READ_FAILED", "Unable to read video response."))?,
            };
            let Some(chunk) = chunk else { break };
            bytes = bytes
                .checked_add(chunk.len())
                .filter(|bytes| *bytes <= max_bytes)
                .ok_or(Error(
                    "VIDEO_TOO_LARGE",
                    "Video exceeds the configured byte limit.",
                ))?;
            hash.update(&chunk);
            // The worker owns the anonymous file, including if this future is dropped.
            file = tokio::task::spawn_blocking(move || {
                file.write_all(&chunk)?;
                Ok::<_, io::Error>(file)
            })
            .await
            .map_err(|_| video_write_error())?
            .map_err(|_| video_write_error())?;
            video_check_cancel(&cancellation)?;
        }
        if bytes == 0 {
            return Err(Error("INVALID_VIDEO", "Video response is empty."));
        }
        video_check_cancel(&cancellation)?;
        let digest = hash
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        Ok(Self {
            files,
            file,
            reference: VideoReference {
                attachment_id: format!("sha256:{digest}"),
                media_type,
                bytes,
                name: match media_type {
                    VideoMime::Mp4 => "generated-video.mp4",
                    VideoMime::Webm => "generated-video.webm",
                }
                .into(),
            },
        })
    }

    pub fn reference(&self) -> Value {
        json!(&self.reference)
    }

    /// Publish under the session writer lock before logging the returned reference.
    /// Object and filename entries are independent single-link files.
    pub fn publish(mut self) -> Result<(), Error> {
        let digest = identifier_digest(&self.reference.attachment_id)?;
        let object = Path::new(ROOT)
            .join("file-objects")
            .join(&digest[..2])
            .join(digest);
        let alias = Path::new(ROOT)
            .join("files")
            .join(&digest[..2])
            .join(digest)
            .join(&self.reference.name);
        for path in [object, alias] {
            video_publish_file(
                &self.files,
                &mut self.file,
                &path,
                self.reference.bytes,
                digest,
            )?;
        }
        Ok(())
    }
}

fn video_check_cancel(cancel: &tokio::sync::watch::Receiver<bool>) -> Result<(), Error> {
    if *cancel.borrow() {
        Err(video_cancelled())
    } else {
        Ok(())
    }
}

fn video_cancelled() -> Error {
    Error("CANCELLED", "Video download was cancelled.")
}
fn video_write_error() -> Error {
    Error(
        "ATTACHMENT_WRITE_FAILED",
        "Unable to persist video attachment.",
    )
}

fn video_directory(
    files: &hydra_desktop_rust::files::WorkspaceFiles,
    relative: &Path,
) -> io::Result<Dir> {
    let mut path = files.root.clone();
    let mut directory = files.open_private_directory(&path, false)?;
    for component in relative.components() {
        #[cfg(unix)]
        let parent = directory;
        path.push(component);
        directory = files.open_private_directory(&path, true)?;
        #[cfg(unix)]
        parent.into_std_file().sync_all()?;
    }
    Ok(directory)
}

struct VideoTemporary<'a> {
    directory: &'a Dir,
    name: String,
}
impl Drop for VideoTemporary<'_> {
    fn drop(&mut self) {
        let _ = self.directory.remove_file(&self.name);
    }
}

fn video_publish_file(
    files: &hydra_desktop_rust::files::WorkspaceFiles,
    source: &mut cap_std::fs::File,
    path: &Path,
    bytes: usize,
    expected_digest: &str,
) -> Result<(), Error> {
    let directory =
        video_directory(files, path.parent().unwrap()).map_err(|_| video_write_error())?;
    let temporary = VideoTemporary {
        directory: &directory,
        name: format!(".video-{}", uuid::Uuid::new_v4()),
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
        .map_err(|_| video_write_error())?;
    source.rewind().map_err(|_| video_write_error())?;
    let copied =
        io::copy(&mut source.take(bytes as u64), &mut output).map_err(|_| video_write_error())?;
    if copied != bytes as u64 {
        return Err(corrupt());
    }
    output.sync_all().map_err(|_| video_write_error())?;
    #[cfg(unix)]
    {
        use cap_std::fs::{Permissions, PermissionsExt};
        output
            .set_permissions(Permissions::from_mode(0o400))
            .map_err(|_| video_write_error())?;
    }
    drop(output);
    match directory.hard_link(&temporary.name, &directory, path.file_name().unwrap()) {
        Ok(()) => {
            directory
                .remove_file(&temporary.name)
                .map_err(|_| video_write_error())?;
            #[cfg(unix)]
            directory
                .open(".")
                .and_then(|file| file.sync_all())
                .map_err(|_| video_write_error())?;
        }
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(_) => return Err(video_write_error()),
    }
    let stored = files
        .snapshot(&files.root.join(path), bytes)
        .map_err(|_| corrupt())?
        .ok_or_else(corrupt)?;
    if stored.bytes.len() != bytes || digest(&stored.bytes) != expected_digest {
        return Err(corrupt());
    }
    Ok(())
}

#[derive(Deserialize, Serialize)]
#[serde(untagged)]
pub(super) enum MediaReference {
    Image(Reference),
    Video(VideoReference),
}

impl MediaReference {
    pub fn from_value(value: &Value) -> Result<Self, Error> {
        serde_json::from_value(value.clone()).map_err(|_| invalid_reference())
    }

    pub fn base64(&self, profile: &Path) -> Result<String, Error> {
        match self {
            Self::Image(image) => image.base64(profile),
            Self::Video(video) => video.base64(profile),
        }
    }

    /// Archive pathname derived from the validated durable media reference.
    pub fn archive_path(&self) -> Result<String, Error> {
        match self {
            Self::Image(image) => {
                reference_digest(&image.attachment_id, image.bytes)?;
                let extension = match image.media_type {
                    Mime::Png => "png",
                    Mime::Jpeg => "jpg",
                    Mime::Webp => "webp",
                    Mime::Gif => "gif",
                };
                Ok(format!("media/{}.{extension}", image.attachment_id))
            }
            Self::Video(video) => {
                let digest = identifier_digest(&video.attachment_id)?;
                if !is_file_name(&video.name) || video.bytes == 0 {
                    return Err(invalid_reference());
                }
                Ok(format!("files/{}/{digest}/{}", &digest[..2], video.name))
            }
        }
    }

    /// Copy verified media with bounded memory. A corrupt streamed file fails the archive.
    pub fn write_archive(&self, profile: &Path, output: &mut dyn Write) -> Result<(), Error> {
        match self {
            Self::Image(image) => output
                .write_all(&image.read_verified(profile)?.data)
                .map_err(read_error),
            Self::Video(video) => {
                if video.bytes == 0 {
                    return Err(invalid_reference());
                }
                write_archived_file(
                    profile,
                    &video.attachment_id,
                    &video.name,
                    video.bytes,
                    output,
                )
            }
        }
    }
}

/// Stream a private file object through a checked handle and verify its durable hash and length.
pub(super) fn write_archived_file(
    profile: &Path,
    id: &str,
    name: &str,
    bytes: usize,
    output: &mut dyn Write,
) -> Result<(), Error> {
    let digest = identifier_digest(id)?;
    if !is_file_name(name) || bytes as u64 > 9_007_199_254_740_991 {
        return Err(invalid_reference());
    }
    let reference = super::file_store::FileReference {
        attachment_id: id.into(),
        name: name.into(),
        bytes: bytes as u64,
    };
    let mut file = super::file_store::open_verified(profile, &reference)?;
    if file.metadata().map_err(read_error)?.len() != bytes as u64 {
        return Err(corrupt());
    }
    let mut remaining = bytes;
    let mut hash = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    while remaining > 0 {
        let count = file
            .read(&mut buffer[..remaining.min(64 * 1024)])
            .map_err(read_error)?;
        if count == 0 {
            return Err(corrupt());
        }
        hash.update(&buffer[..count]);
        output.write_all(&buffer[..count]).map_err(read_error)?;
        remaining -= count;
    }
    let actual: String = hash
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    if actual != digest || file.metadata().map_err(read_error)?.len() != bytes as u64 {
        return Err(corrupt());
    }
    Ok(())
}

struct Object {
    digest: String,
    bytes: Vec<u8>,
}

#[derive(Clone)]
pub(super) enum StagedAttachment {
    File(super::file_store::FileReference),
    Image {
        attachment: Reference,
        encoded_bytes: usize,
    },
}

/// Normalize a bounded raw upload and publish the same immutable image object as inline admission.
pub(super) fn publish_image_bytes(
    profile: &Path,
    bytes: Vec<u8>,
    media_type: Mime,
    name: Option<&str>,
    config: Config,
) -> Result<Reference, Error> {
    let (reference, objects) = stage_image_bytes(bytes, media_type, name, config)?;
    objects.publish(profile)?;
    Ok(reference)
}

/// Prepare an image and its immutable object before the caller commits it.
pub(super) fn stage_image_bytes(
    bytes: Vec<u8>,
    media_type: Mime,
    name: Option<&str>,
    config: Config,
) -> Result<(Reference, Objects), Error> {
    let (reference, object) = prepare_image_bytes(bytes, media_type, name, config)?;
    Ok((reference, Objects(vec![object])))
}

fn prepare_image_bytes(
    bytes: Vec<u8>,
    media_type: Mime,
    name: Option<&str>,
    config: Config,
) -> Result<(Reference, Object), Error> {
    if bytes.len() > config.max_image_bytes.min(config.max_message_image_bytes) {
        return Err(too_large());
    }
    let normalized = config.with_compression(|| {
        image_normalization::normalize(bytes, media_type, config.decode_limits(), config.normalization_policy())
    })?;
    if !(1..=MAX_STORED_IMAGE_BYTES).contains(&normalized.data.len()) {
        return Err(Error(
            "ATTACHMENT_WRITE_FAILED",
            "The normalized image exceeds the storage object limit.",
        ));
    }
    let digest = digest(&normalized.data);
    let reference = Reference {
        attachment_id: format!("sha256:{digest}"),
        media_type: normalized.media_type,
        bytes: normalized.data.len(),
        width: normalized.width,
        height: normalized.height,
        name: name.and_then(display_name),
        original_dimensions: normalized.original_dimensions,
    };
    Ok((reference, Object { digest, bytes: normalized.data }))
}

fn charge_image(config: Config, count: &mut usize, total: &mut usize, bytes: usize) -> Result<(), Error> {
    *count += 1;
    if *count > config.max_images_per_message {
        return Err(Error(
            "TOO_MANY_IMAGES",
            "Image batch exceeds the configured image-count limit.",
        ));
    }
    if bytes > config.max_image_bytes {
        return Err(too_large());
    }
    *total = total
        .checked_add(bytes)
        .filter(|total| *total <= config.max_message_image_bytes)
        .ok_or(Error(
            "IMAGES_TOO_LARGE",
            "Images exceed the message byte limit.",
        ))?;
    Ok(())
}

pub(super) struct Prepared {
    pub content: Value,
    pub objects: Objects,
}

#[derive(Default)]
pub(super) struct Objects(Vec<Object>);

impl Prepared {
    pub fn new(parts: Vec<PromptPart>) -> Result<Self, Error> {
        Self::with_config(parts, Config::default())
    }

    pub fn with_config(parts: Vec<PromptPart>, config: Config) -> Result<Self, Error> {
        Self::with_uploads(parts, config, |_| None)
    }

    pub fn with_uploads(
        parts: Vec<PromptPart>,
        config: Config,
        mut resolve: impl FnMut(&str) -> Option<StagedAttachment>,
    ) -> Result<Self, Error> {
        if parts
            .iter()
            .filter(|part| matches!(part, PromptPart::Image { .. }))
            .count()
            > config.max_images_per_message
        {
            return Err(Error(
                "TOO_MANY_IMAGES",
                "Image batch exceeds the configured image-count limit.",
            ));
        }
        let mut content = Vec::with_capacity(parts.len());
        let mut objects = Vec::new();
        let mut total = 0;
        let mut image_count = 0;
        for part in parts {
            match part {
                PromptPart::Text { text } => content.push(json!({"type":"text","text":text})),
                PromptPart::File { receipt_id } => {
                    let attachment = resolve(&receipt_id).ok_or(Error(
                        "FILE_NOT_STAGED",
                        "File attachment receipt is unknown or belongs to another session.",
                    ))?;
                    match attachment {
                        StagedAttachment::File(file) => {
                            let file = super::file_store::FileReference::from_value(&json!(file))?;
                            content.push(json!({"type":"file","attachment":file}));
                        }
                        StagedAttachment::Image {
                            attachment,
                            encoded_bytes,
                        } => {
                            charge_image(config, &mut image_count, &mut total, encoded_bytes)?;
                            content.push(json!({"type":"image","attachment":attachment}));
                        }
                    }
                }
                PromptPart::Image {
                    media_type,
                    data,
                    name,
                } => {
                    if data.len() > config.max_image_bytes.div_ceil(3).saturating_mul(4) {
                        return Err(too_large());
                    }
                    let bytes = STANDARD
                        .decode(data)
                        .ok()
                        .filter(|data| !data.is_empty())
                        .ok_or(Error(
                            "INVALID_IMAGE_BASE64",
                            "Image upload is not canonical base64.",
                        ))?;
                    charge_image(config, &mut image_count, &mut total, bytes.len())?;
                    let (reference, object) =
                        prepare_image_bytes(bytes, media_type, name.as_deref(), config)?;
                    content.push(json!({"type":"image","attachment":reference}));
                    if !objects
                        .iter()
                        .any(|existing: &Object| existing.digest == object.digest)
                    {
                        objects.push(object);
                    }
                }
            }
        }
        Ok(Self {
            content: json!(content),
            objects: Objects(objects),
        })
    }
}

impl Objects {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn publish(self, profile: &Path) -> Result<(), Error> {
        if self.0.is_empty() {
            return Ok(());
        }
        let files = hydra_desktop_rust::files::WorkspaceFiles::open(profile.to_owned())
            .map_err(|_| write_error())?;
        let staging =
            video_directory(&files, &Path::new(ROOT).join("tmp")).map_err(|_| write_error())?;
        for object in self.0 {
            let (bucket, target) = object_path(&object.digest);
            let directory = video_directory(&files, &bucket).map_err(|_| write_error())?;
            let temporary = uuid::Uuid::new_v4().to_string();
            let mut options = OpenOptions::new();
            options.create_new(true).write(true);
            #[cfg(unix)]
            {
                use cap_std::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut file = staging
                .open_with(&temporary, &options)
                .map_err(|_| write_error())?;
            let result = file.write_all(&object.bytes).and_then(|()| file.sync_all());
            drop(file);
            let published = result.map_err(|_| write_error()).and_then(|()| {
                match staging.hard_link(&temporary, &directory, target.file_name().unwrap()) {
                    Ok(()) => Ok(()),
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
                    Err(_) => Err(write_error()),
                }
            });
            let cleaned = staging.remove_file(&temporary);
            published?;
            cleaned.map_err(|_| write_error())?;
            verified_image_object(
                &directory,
                target.file_name().unwrap(),
                object.bytes.len(),
                &object.digest,
                None,
                true,
            )?;
            #[cfg(unix)]
            for level in bucket.ancestors() {
                let level = if level.as_os_str().is_empty() {
                    Path::new(".")
                } else {
                    level
                };
                files
                    .open_private_directory(&files.root.join(level), false)
                    .and_then(|dir| dir.into_std_file().sync_all())
                    .map_err(|_| write_error())?;
            }
        }
        Ok(())
    }

}

/// Save the validated source screenshot in the Browser's private artifact store.
pub(super) fn write_browser_artifact(profile: &Path, filename: &str, source: &[u8]) -> io::Result<PathBuf> {
        if !is_file_name(filename) {
            return Err(io::Error::other("invalid Browser artifact filename"));
        }
        let profile_dir = Dir::open_ambient_dir(profile, ambient_authority())?;
        let root = Path::new(BROWSER_ARTIFACTS);
        create_private_dir(&profile_dir, root)?;
        let artifacts = profile_dir.open_dir(root)?;
        let instance = format!("capture-{}", uuid::Uuid::new_v4());
        let mut builder = DirBuilder::new();
        builder.recursive(false);
        #[cfg(unix)]
        {
            use cap_std::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        artifacts.create_dir_with(&instance, &builder)?;
        let capture = artifacts.open_dir(&instance)?;
        let mut options = OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        {
            use cap_std::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = capture.open_with(filename, &options)?;
        let result = file.write_all(source).and_then(|()| file.sync_all());
        drop(file);
        if let Err(error) = result {
            let _ = capture.remove_file(filename);
            drop(capture);
            let _ = artifacts.remove_dir(&instance);
            return Err(error);
        }
        Ok(profile.join(root).join(instance).join(filename))
}

fn create_private_dir(dir: &Dir, path: &Path) -> io::Result<()> {
    let mut builder = DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use cap_std::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    dir.create_dir_with(path, &builder)
}

impl Reference {
    pub fn from_value(value: &Value) -> Result<Self, Error> {
        serde_json::from_value(value.clone()).map_err(|_| invalid_reference())
    }

    pub fn base64(&self, profile: &Path) -> Result<String, Error> {
        Ok(STANDARD.encode(self.read_verified(profile)?.data))
    }

    pub fn dimensions(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub fn read_verified(&self, profile: &Path) -> Result<VerifiedImage, Error> {
        let digest = self.validated_digest()?;
        let files = hydra_desktop_rust::files::WorkspaceFiles::open(profile.to_owned())
            .map_err(read_error)?;
        let (bucket, path) = object_path(digest);
        let directory = files
            .open_private_directory(&files.root.join(bucket), false)
            .map_err(read_error)?;
        let data = verified_image_object(
            &directory,
            path.file_name().unwrap(),
            self.bytes,
            digest,
            Some((self.media_type, self.width, self.height)),
            false,
        )?;
        Ok(VerifiedImage {
            attachment_id: self.attachment_id.clone(),
            media_type: self.media_type.name(),
            data,
            width: self.width,
            height: self.height,
        })
    }

    fn validated_digest(&self) -> Result<&str, Error> {
        if self.width == 0 || self.height == 0 {
            return Err(invalid_reference());
        }
        reference_digest(&self.attachment_id, self.bytes)
    }

    pub fn model_part(&self, profile: &Path) -> Result<Value, Error> {
        let data = self.base64(profile)?;
        Ok(
            json!({"type":"image_url","image_url":{"url":format!("data:{};base64,{data}", self.media_type.name())}}),
        )
    }
}

impl VideoReference {
    fn base64(&self, profile: &Path) -> Result<String, Error> {
        let digest = identifier_digest(&self.attachment_id)?;
        if self.bytes == 0 || self.bytes as u64 > 9_007_199_254_740_991 || !is_file_name(&self.name)
        {
            return Err(invalid_reference());
        }
        let files = hydra_desktop_rust::files::WorkspaceFiles::open(profile.to_owned())
            .map_err(read_error)?;
        let path = Path::new(ROOT)
            .join("files")
            .join(&digest[..2])
            .join(digest)
            .join(&self.name);
        let stored = files
            .snapshot(&profile.join(path), self.bytes)
            .map_err(read_error)?
            .ok_or(Error(
                "ATTACHMENT_NOT_FOUND",
                "Attachment object is missing.",
            ))?;
        if stored.bytes.len() != self.bytes || self::digest(&stored.bytes) != digest {
            return Err(corrupt());
        }
        Ok(STANDARD.encode(stored.bytes))
    }
}

fn reference_digest(id: &str, bytes: usize) -> Result<&str, Error> {
    if !(1..=MAX_STORED_IMAGE_BYTES).contains(&bytes) {
        return Err(invalid_reference());
    }
    identifier_digest(id)
}

pub(super) fn identifier_digest(id: &str) -> Result<&str, Error> {
    id.strip_prefix("sha256:")
        .filter(|id| {
            id.len() == 64
                && id
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        })
        .ok_or_else(invalid_reference)
}

pub(super) fn is_file_name(name: &str) -> bool {
    if name.is_empty()
        || name.len() > 255
        || name.trim() != name
        || name.ends_with('.')
        || name
            .chars()
            .any(|c| c.is_ascii_control() || r#"<>:"/\|?*"#.contains(c))
    {
        return false;
    }
    let stem = name
        .split('.')
        .next()
        .unwrap()
        .trim_end_matches(' ')
        .to_ascii_lowercase();
    let device_number = stem
        .strip_prefix("com")
        .or_else(|| stem.strip_prefix("lpt"));
    !matches!(stem.as_str(), "con" | "prn" | "aux" | "nul")
        && !device_number.is_some_and(|n| matches!(n.as_bytes(), [b'1'..=b'9']))
}

pub(super) fn referenced_media<'a>(events: &'a [Value], id: &str) -> Option<&'a Value> {
    for event in events {
        let data = &event["data"];
        if event["type"] == "tool/result" {
            let meta = &data["meta"];
            let media = match meta["kind"].as_str() {
                Some("tool-images") => meta["images"].as_array(),
                Some("tool-videos") => meta["videos"].as_array(),
                _ => None,
            };
            if let Some(reference) =
                media.and_then(|items| items.iter().find(|item| item["attachmentId"] == id))
            {
                return Some(reference);
            }
        }
        if let Some(reference) = image_in_content(&data["content"], id)
            .or_else(|| image_in_content(&data["message"]["content"], id))
        {
            return Some(reference);
        }
        if event["type"] == "agent/inbox/spliced" {
            if let Some(reference) = data["inserted"].as_array().and_then(|messages| {
                messages
                    .iter()
                    .find_map(|message| image_in_content(&message["content"], id))
            }) {
                return Some(reference);
            }
        }
        if event["type"] == "assistant/chunk" && data["chunk"]["type"] == "block-end" {
            if let Some(reference) = image_in_block(&data["chunk"]["block"], id) {
                return Some(reference);
            }
        }
    }
    None
}

fn image_in_content<'a>(content: &'a Value, id: &str) -> Option<&'a Value> {
    content
        .as_array()?
        .iter()
        .find_map(|block| image_in_block(block, id))
}

fn image_in_block<'a>(block: &'a Value, id: &str) -> Option<&'a Value> {
    match block["type"].as_str()? {
        "image" if block["attachment"]["attachmentId"] == id => Some(&block["attachment"]),
        "tool-result" => image_in_content(&block["content"], id),
        _ => None,
    }
}

fn object_path(digest: &str) -> (PathBuf, PathBuf) {
    let root: PathBuf = Path::new(ROOT).components().collect();
    let bucket = root.join("objects").join(&digest[..2]);
    let path = bucket.join(digest);
    (bucket, path)
}

/// Resolve a durable normalized object; already sealed objects require metadata checks only.
pub(super) fn normalized_image_path(
    profile: &Path,
    reference: &Reference,
) -> Result<PathBuf, Error> {
    let digest = reference.validated_digest()?;
    let files =
        hydra_desktop_rust::files::WorkspaceFiles::open(profile.to_owned()).map_err(read_error)?;
    let (bucket, path) = object_path(digest);
    let directory = files
        .open_private_directory(&files.root.join(bucket), false)
        .map_err(read_error)?;
    let file = open_image_object(&directory, path.file_name().unwrap(), false)?;
    check_image_object(&file, reference.bytes)?;
    if !image_is_readonly(&file)? {
        drop(file);
        verified_image_object(
            &directory,
            path.file_name().unwrap(),
            reference.bytes,
            digest,
            Some((reference.media_type, reference.width, reference.height)),
            true,
        )?;
    }
    Ok(profile.join(path))
}

/// Match only the normalized-object layout without inspecting the filesystem.
pub(super) fn normalized_image_id(profile: &Path, path: &Path) -> Option<String> {
    let relative = path.strip_prefix(profile).ok()?;
    let id = format!("sha256:{}", relative.file_name()?.to_str()?);
    let digest = identifier_digest(&id).ok()?;
    (relative == object_path(digest).1).then_some(id)
}

pub(super) fn open_image_object(
    directory: &Dir,
    name: &std::ffi::OsStr,
    attributes: bool,
) -> Result<cap_std::fs::File, Error> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use cap_fs_ext::{FollowSymlinks, OpenOptionsFollowExt};
        options.follow(FollowSymlinks::No);
        let _ = attributes;
    }
    #[cfg(windows)]
    {
        use cap_std::fs::OpenOptionsExt;
        use windows_sys::Win32::{
            Foundation::GENERIC_READ,
            Storage::FileSystem::{
                FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE, FILE_SHARE_READ,
                FILE_WRITE_ATTRIBUTES,
            },
        };
        options
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE);
        if attributes {
            options.access_mode(GENERIC_READ | FILE_WRITE_ATTRIBUTES);
        }
    }
    directory.open_with(name, &options).map_err(read_error)
}

pub(super) fn check_image_object(file: &cap_std::fs::File, bytes: usize) -> Result<(), Error> {
    let metadata = file.metadata().map_err(read_error)?;
    if !metadata.is_file() || metadata.len() != bytes as u64 {
        return Err(corrupt());
    }
    #[cfg(unix)]
    {
        use cap_std::fs::MetadataExt;
        if metadata.nlink() != 1 {
            return Err(corrupt());
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DEVICE,
            FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
        };
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
            return Err(read_error(io::Error::last_os_error()));
        }
        if info.nNumberOfLinks != 1
            || info.dwFileAttributes
                & (FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_DEVICE | FILE_ATTRIBUTE_DIRECTORY)
                != 0
        {
            return Err(corrupt());
        }
    }
    Ok(())
}

pub(super) fn image_is_readonly(file: &cap_std::fs::File) -> Result<bool, Error> {
    let permissions = file.metadata().map_err(read_error)?.permissions();
    #[cfg(unix)]
    {
        use cap_std::fs::PermissionsExt;
        return Ok(permissions.mode() & 0o777 == 0o400);
    }
    #[cfg(not(unix))]
    {
        Ok(permissions.readonly())
    }
}

fn verified_image_object(
    directory: &Dir,
    name: &std::ffi::OsStr,
    bytes: usize,
    expected_digest: &str,
    expected: Option<(Mime, u32, u32)>,
    seal: bool,
) -> Result<Vec<u8>, Error> {
    let mut file = open_image_object(directory, name, false)?;
    check_image_object(&file, bytes)?;
    let needs_seal = seal && !image_is_readonly(&file)?;
    if needs_seal {
        drop(file);
        file = open_image_object(directory, name, true)?;
        check_image_object(&file, bytes)?;
    }
    let mut data = Vec::with_capacity(bytes);
    (&mut file)
        .take(bytes as u64 + 1)
        .read_to_end(&mut data)
        .map_err(read_error)?;
    if data.len() != bytes
        || digest(&data) != expected_digest
        || expected.is_some_and(|expected| inspect_stored(&data).ok() != Some(expected))
    {
        return Err(corrupt());
    }
    check_image_object(&file, bytes)?;
    if needs_seal {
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
        if !image_is_readonly(&file)? {
            return Err(write_error());
        }
    }
    Ok(data)
}

pub(super) fn digest(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn display_name(value: &str) -> Option<String> {
    let leaf: String = value
        .rsplit(['/', '\\'])
        .next()?
        .chars()
        .filter(|c| !c.is_ascii_control())
        .collect();
    let mut units = 0;
    let name: String = leaf
        .trim()
        .chars()
        .take_while(|c| {
            units += c.len_utf16();
            units <= 255
        })
        .collect();
    (!name.is_empty()).then_some(name)
}

fn inspect_stored(data: &[u8]) -> Result<(Mime, u32, u32), Error> {
    let malformed = |_| Error("INVALID_IMAGE", "Unsupported or malformed image data.");
    let mut reader = ImageReader::new(Cursor::new(data))
        .with_guessed_format()
        .map_err(|_| Error("INVALID_IMAGE", "Unsupported or malformed image data."))?;
    let mime = reader.format().and_then(Mime::from_format).ok_or(Error(
        "INVALID_IMAGE",
        "Unsupported or malformed image data.",
    ))?;
    reader.limits(image::Limits::default());
    let decoder = reader.into_decoder().map_err(malformed)?;
    let (width, height) = decoder.dimensions();
    Ok((mime, width, height))
}

/// Read declared dimensions for a producer that validates its source metadata.
pub(super) fn source_image_dimensions(source: &[u8], expected: Mime) -> Result<(u32, u32), Error> {
    let (mime, width, height) = inspect_stored(source)?;
    if mime != expected {
        return Err(Error("IMAGE_TYPE_MISMATCH", "Declared image type does not match its bytes."));
    }
    Ok((width, height))
}

#[derive(Debug)]
pub(super) struct Error(pub &'static str, pub &'static str);

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.1)
    }
}

impl std::error::Error for Error {}

fn too_large() -> Error {
    Error(
        "IMAGE_TOO_LARGE",
        "Image exceeds the configured byte limit.",
    )
}
fn invalid_reference() -> Error {
    Error("INVALID_ATTACHMENT_REF", "Attachment reference is invalid.")
}
fn corrupt() -> Error {
    Error(
        "ATTACHMENT_CORRUPT",
        "Stored attachment failed integrity verification.",
    )
}
fn read_error(error: io::Error) -> Error {
    if error.kind() == io::ErrorKind::NotFound {
        Error("ATTACHMENT_NOT_FOUND", "Attachment object is missing.")
    } else {
        Error("ATTACHMENT_READ_FAILED", "Unable to read image attachment.")
    }
}

#[cfg(test)]
mod image_object_tests {
    use super::*;

    fn fixture_image() -> (Prepared, Reference, Vec<u8>) {
        let mut bytes = Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(2, 1)
            .write_to(&mut bytes, ImageFormat::Png)
            .unwrap();
        let bytes = bytes.into_inner();
        let prepared = Prepared::new(vec![PromptPart::Image {
            media_type: Mime::Png,
            data: STANDARD.encode(&bytes),
            name: None,
        }])
        .unwrap();
        let reference = Reference::from_value(&prepared.content[0]["attachment"]).unwrap();
        (prepared, reference, bytes)
    }

    fn writable(path: &Path) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        #[cfg(windows)]
        {
            let mut permissions = std::fs::metadata(path).unwrap().permissions();
            permissions.set_readonly(false);
            std::fs::set_permissions(path, permissions).unwrap();
        }
    }

    #[test]
    fn binary_image_upload_matches_inline_metadata_and_sealed_source_bytes() {
        let profile = tempfile::tempdir().unwrap();
        let (_, _, bytes) = fixture_image();
        let name = Some("C:\\uploads\\ note\n.png ");
        let inline = Prepared::new(vec![PromptPart::Image {
            media_type: Mime::Png,
            data: STANDARD.encode(&bytes),
            name: name.map(str::to_owned),
        }])
        .unwrap();
        let reference = publish_image_bytes(profile.path(), bytes.clone(), Mime::Png, name, Config::default()).unwrap();
        assert_eq!(json!(reference), inline.content[0]["attachment"]);
        assert_eq!(reference.name.as_deref(), Some("note.png"));
        let path = normalized_image_path(profile.path(), &reference).unwrap();
        assert!(std::fs::metadata(&path).unwrap().permissions().readonly());
        assert_eq!(reference.read_verified(profile.path()).unwrap().data, bytes);
        inline.objects.publish(profile.path()).unwrap();
        assert_eq!(reference.read_verified(profile.path()).unwrap().data, bytes);
        writable(&path);
    }

    #[test]
    fn binary_image_upload_rejects_invalid_bytes_before_creating_storage() {
        let profile = tempfile::tempdir().unwrap();
        let (_, _, bytes) = fixture_image();
        let config = Config { max_image_bytes: 512, max_image_dimension: 8, ..Config::default() };
        let mut oversized_dimensions = Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(config.max_image_dimension + 1, 1)
            .write_to(&mut oversized_dimensions, ImageFormat::Png)
            .unwrap();
        for (bytes, media_type, expected) in [
            (Vec::new(), Mime::Png, "INVALID_IMAGE"),
            (b"not an image".to_vec(), Mime::Png, "INVALID_IMAGE"),
            (bytes[..35].to_vec(), Mime::Png, "INVALID_IMAGE"),
            (bytes, Mime::Jpeg, "IMAGE_TYPE_MISMATCH"),
            (
                vec![0; config.max_image_bytes + 1],
                Mime::Png,
                "IMAGE_TOO_LARGE",
            ),
            (
                oversized_dimensions.into_inner(),
                Mime::Png,
                "IMAGE_DIMENSION_TOO_LARGE",
            ),
        ] {
            let error = publish_image_bytes(profile.path(), bytes, media_type, None, config)
                .err()
                .unwrap();
            assert_eq!(error.0, expected);
            assert!(!profile.path().join(ROOT).exists());
        }
        for (name, mime) in [
            ("image/png", Mime::Png),
            ("image/jpeg", Mime::Jpeg),
            ("image/webp", Mime::Webp),
            ("image/gif", Mime::Gif),
        ] {
            assert_eq!(Mime::parse(name), Some(mime));
        }
        for name in [
            "image/jpg",
            "IMAGE/PNG",
            "image/png; charset=utf-8",
            "text/plain",
            "",
        ] {
            assert_eq!(Mime::parse(name), None);
        }
    }

    #[test]
    fn staged_images_and_files_preserve_prompt_order_without_copying_published_images() {
        let (_, reference, bytes) = fixture_image();
        let file = super::super::file_store::FileReference {
            attachment_id: format!("sha256:{}", digest(b"note")),
            name: "note.txt".into(),
            bytes: 4,
        };
        let prepared = Prepared::with_uploads(
            vec![
                PromptPart::Text {
                    text: "before".into(),
                },
                PromptPart::File {
                    receipt_id: "image".into(),
                },
                PromptPart::File {
                    receipt_id: "file".into(),
                },
                PromptPart::File {
                    receipt_id: "image".into(),
                },
            ],
            Config::default(),
            |id| match id {
                "image" => Some(StagedAttachment::Image {
                    attachment: reference.clone(),
                    encoded_bytes: bytes.len(),
                }),
                "file" => Some(StagedAttachment::File(file.clone())),
                _ => None,
            },
        )
        .unwrap();
        assert_eq!(
            prepared.content,
            json!([
                {"type":"text","text":"before"},
                {"type":"image","attachment":reference},
                {"type":"file","attachment":file},
                {"type":"image","attachment":reference},
            ])
        );
        assert!(prepared.objects.is_empty());
        assert_eq!(
            Prepared::with_uploads(
                vec![PromptPart::File {
                    receipt_id: "unknown".into()
                }],
                Config::default(),
                |_| None
            )
            .err()
            .unwrap()
            .0,
            "FILE_NOT_STAGED"
        );
    }

    #[test]
    fn staged_and_inline_images_share_occurrence_and_original_upload_byte_limits() {
        let (_, reference, bytes) = fixture_image();
        let config = Config::default();
        let max_images = config.max_images_per_message;
        for (staged_count, accepted) in [(max_images - 1, true), (max_images, false)] {
            let mut parts: Vec<_> = (0..staged_count)
                .map(|_| PromptPart::File {
                    receipt_id: "image".into(),
                })
                .collect();
            parts.push(PromptPart::Image {
                media_type: Mime::Png,
                data: STANDARD.encode(&bytes),
                name: None,
            });
            let result = Prepared::with_uploads(parts, config, |_| {
                Some(StagedAttachment::Image {
                    attachment: reference.clone(),
                    encoded_bytes: bytes.len(),
                })
            });
            if accepted {
                let prepared = result.unwrap();
                assert_eq!(prepared.content.as_array().unwrap().len(), max_images);
                assert_eq!(prepared.objects.0.len(), 1);
            } else {
                assert_eq!(result.err().unwrap().0, "TOO_MANY_IMAGES");
            }
        }
        let config = Config { max_message_image_bytes: bytes.len() * 2 - 1, ..config };
        let over_budget = Prepared::with_uploads(
            vec![
                PromptPart::File {
                    receipt_id: "image".into(),
                },
                PromptPart::Image {
                    media_type: Mime::Png,
                    data: STANDARD.encode(&bytes),
                    name: None,
                },
            ],
            config,
            |_| {
                Some(StagedAttachment::Image {
                    attachment: reference.clone(),
                    encoded_bytes: bytes.len(),
                })
            },
        );
        assert_eq!(over_budget.err().unwrap().0, "IMAGES_TOO_LARGE");
        let mut count = 0;
        let mut total = usize::MAX;
        assert_eq!(
            charge_image(config, &mut count, &mut total, 1).err().unwrap().0,
            "IMAGES_TOO_LARGE"
        );
    }

    #[test]
    fn published_images_are_sealed_and_publication_retries_preserve_the_original() {
        let profile = tempfile::tempdir().unwrap();
        let (prepared, reference, bytes) = fixture_image();
        prepared.objects.publish(profile.path()).unwrap();
        let path = normalized_image_path(profile.path(), &reference).unwrap();
        assert!(std::fs::metadata(&path).unwrap().permissions().readonly());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o400
            );
        }
        #[cfg(windows)]
        assert_eq!(
            std::fs::OpenOptions::new()
                .write(true)
                .open(&path)
                .unwrap_err()
                .kind(),
            io::ErrorKind::PermissionDenied
        );
        assert_eq!(reference.read_verified(profile.path()).unwrap().data, bytes);
        let (again, _, _) = fixture_image();
        again.objects.publish(profile.path()).unwrap();
        assert_eq!(
            std::fs::read_dir(profile.path().join(ROOT).join("tmp"))
                .unwrap()
                .count(),
            0
        );
        assert_eq!(
            normalized_image_id(profile.path(), &path),
            Some(reference.attachment_id.clone())
        );
        writable(&path);
    }

    #[test]
    fn legacy_mutable_objects_are_verified_before_sealing() {
        let profile = tempfile::tempdir().unwrap();
        let (prepared, reference, bytes) = fixture_image();
        prepared.objects.publish(profile.path()).unwrap();
        let path = profile
            .path()
            .join(object_path(reference.validated_digest().unwrap()).1);
        writable(&path);
        assert_eq!(reference.read_verified(profile.path()).unwrap().data, bytes);
        assert!(!std::fs::metadata(&path).unwrap().permissions().readonly());
        normalized_image_path(profile.path(), &reference).unwrap();
        assert!(std::fs::metadata(&path).unwrap().permissions().readonly());
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        writable(&path);
        let mut changed = bytes;
        changed[20] ^= 1;
        std::fs::write(&path, &changed).unwrap();
        let before = std::fs::metadata(&path).unwrap().permissions();
        assert!(normalized_image_path(profile.path(), &reference).is_err());
        assert_eq!(std::fs::metadata(&path).unwrap().permissions(), before);
    }

    #[test]
    fn sealed_path_projection_does_not_replace_verified_content_reads() {
        let profile = tempfile::tempdir().unwrap();
        let (prepared, reference, mut bytes) = fixture_image();
        prepared.objects.publish(profile.path()).unwrap();
        let path = profile
            .path()
            .join(object_path(reference.validated_digest().unwrap()).1);
        writable(&path);
        bytes[20] ^= 1;
        std::fs::write(&path, &bytes).unwrap();
        let mut permissions = std::fs::metadata(&path).unwrap().permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&path, permissions).unwrap();
        assert_eq!(
            normalized_image_path(profile.path(), &reference).unwrap(),
            path
        );
        assert!(reference.read_verified(profile.path()).is_err());
        writable(&path);
    }

    #[test]
    fn existing_outside_hard_links_are_refused_without_changing_the_outside_file() {
        let profile = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let (prepared, reference, bytes) = fixture_image();
        let (bucket, target) = object_path(reference.validated_digest().unwrap());
        std::fs::create_dir_all(profile.path().join(bucket)).unwrap();
        let outside = outside.path().join("outside.png");
        std::fs::write(&outside, &bytes).unwrap();
        let before = std::fs::metadata(&outside).unwrap().permissions();
        let target = profile.path().join(target);
        std::fs::hard_link(&outside, &target).unwrap();
        assert!(normalized_image_path(profile.path(), &reference).is_err());
        assert!(prepared.objects.publish(profile.path()).is_err());
        assert_eq!(std::fs::metadata(&outside).unwrap().permissions(), before);
        assert_eq!(std::fs::read(&outside).unwrap(), bytes);
    }

    #[test]
    fn normalized_reverse_matching_is_pure_and_excludes_variants_and_foreign_paths() {
        let (_, reference, _) = fixture_image();
        let profile = Path::new("not-an-existing-profile");
        let path = profile.join(object_path(reference.validated_digest().unwrap()).1);
        assert_eq!(
            normalized_image_id(profile, &path),
            Some(reference.attachment_id.clone())
        );
        assert!(normalized_image_path(profile, &reference).is_err());
        assert!(normalized_image_id(
            profile,
            &profile
                .join("request-images")
                .join(reference.validated_digest().unwrap())
        )
        .is_none());
        let mut wrong = path.clone();
        wrong.pop();
        wrong.pop();
        wrong.push("zz");
        wrong.push(reference.validated_digest().unwrap());
        assert!(normalized_image_id(profile, &wrong).is_none());
        assert!(normalized_image_id(Path::new("foreign"), &path).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn symbolic_image_objects_never_change_outside_permissions() {
        let profile = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let (prepared, reference, bytes) = fixture_image();
        let (bucket, target) = object_path(reference.validated_digest().unwrap());
        std::fs::create_dir_all(profile.path().join(bucket)).unwrap();
        let outside = outside.path().join("outside.png");
        std::fs::write(&outside, &bytes).unwrap();
        let before = std::fs::metadata(&outside).unwrap().permissions();
        std::os::unix::fs::symlink(&outside, profile.path().join(target)).unwrap();
        assert!(prepared.objects.publish(profile.path()).is_err());
        assert!(normalized_image_path(profile.path(), &reference).is_err());
        assert_eq!(std::fs::metadata(&outside).unwrap().permissions(), before);
    }
}
fn write_error() -> Error {
    Error(
        "ATTACHMENT_WRITE_FAILED",
        "Unable to persist image attachment.",
    )
}
