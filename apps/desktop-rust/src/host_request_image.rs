//! Deterministic bounded request images derived from verified, immutable attachment objects.

use super::attachments::{Error, Reference, VerifiedImage};
use image::{
    metadata::{Cicp, Orientation},
    ColorType, DynamicImage, ImageDecoder, ImageEncoder, ImageReader,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    io::{self, Cursor, Write},
    path::Path,
    sync::{Arc, Condvar, Mutex},
};

pub(super) const MAX_IMAGE_BYTES: usize = 32 * 1024 * 1024;
pub(super) const NAMESPACE: &str = "attachment-local";
const MAX_CONCURRENCY: usize = 8;
const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;
pub(super) const TRANSFORM_VERSION: &str = "rust-request-image-v1/image-0.25.10";
const JPEG_QUALITIES: [u8; 3] = [85, 75, 60];
static TRANSFORMS: CompressionGate = CompressionGate::new();

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Config {
    pub max_image_bytes: usize,
    pub max_images_per_message: usize,
    pub max_message_image_bytes: usize,
    pub max_image_pixels: u64,
    pub max_image_dimension: u32,
    pub normalized_image_max_pixels: u64,
    pub normalized_image_max_dimension: u32,
    pub normalized_image_max_bytes: usize,
    pub request_image_min_shrink_factor: f64,
    pub request_image_byte_headroom: f64,
    pub image_compression_concurrency: usize,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            max_image_bytes: 50 * 1024 * 1024,
            max_images_per_message: 20,
            max_message_image_bytes: 200 * 1024 * 1024,
            max_image_pixels: 64_000_000,
            max_image_dimension: 65_535,
            normalized_image_max_pixels: 2048 * 2048,
            normalized_image_max_dimension: 8192,
            normalized_image_max_bytes: 4 * 1024 * 1024,
            request_image_min_shrink_factor: 1.1,
            request_image_byte_headroom: 0.95,
            image_compression_concurrency: 2,
        }
    }
}

impl Config {
    pub fn parse(value: &Value) -> io::Result<Self> {
        let config: Self = serde_json::from_value(value.clone()).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid attachment-local settings fields",
            )
        })?;
        config.validate()?;
        Ok(config)
    }

    fn validate(self) -> io::Result<()> {
        for (field, value) in [
            ("maxImageBytes", self.max_image_bytes as u64),
            ("maxImagesPerMessage", self.max_images_per_message as u64),
            ("maxMessageImageBytes", self.max_message_image_bytes as u64),
            ("maxImagePixels", self.max_image_pixels),
            ("maxImageDimension", u64::from(self.max_image_dimension)),
            ("normalizedImageMaxPixels", self.normalized_image_max_pixels),
            (
                "normalizedImageMaxDimension",
                u64::from(self.normalized_image_max_dimension),
            ),
            (
                "normalizedImageMaxBytes",
                self.normalized_image_max_bytes as u64,
            ),
        ] {
            if value == 0 || value > MAX_SAFE_INTEGER {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("{field} must be a positive safe integer"),
                ));
            }
        }
        let policy = self.resize_policy();
        let message = if !policy.min_shrink_factor.is_finite() || policy.min_shrink_factor <= 1.0 {
            Some("requestImageMinShrinkFactor must be finite and greater than one")
        } else if !policy.byte_headroom.is_finite()
            || policy.byte_headroom <= 0.0
            || policy.byte_headroom > 1.0
        {
            Some("requestImageByteHeadroom must be finite and within (0, 1]")
        } else if !(1..=MAX_CONCURRENCY).contains(&self.image_compression_concurrency) {
            Some("imageCompressionConcurrency must be an integer from one through eight")
        } else {
            None
        };
        message.map_or(Ok(()), |message| {
            Err(io::Error::new(io::ErrorKind::InvalidInput, message))
        })
    }

    pub fn defaults() -> Value {
        let config = Self::default();
        json!({"maxImageBytes":config.max_image_bytes,
            "maxImagesPerMessage":config.max_images_per_message,
            "maxMessageImageBytes":config.max_message_image_bytes,
            "maxImagePixels":config.max_image_pixels,
            "maxImageDimension":config.max_image_dimension,
            "normalizedImageMaxPixels":config.normalized_image_max_pixels,
            "normalizedImageMaxDimension":config.normalized_image_max_dimension,
            "normalizedImageMaxBytes":config.normalized_image_max_bytes,
            "requestImageMinShrinkFactor":config.request_image_min_shrink_factor,
            "requestImageByteHeadroom":config.request_image_byte_headroom,
            "imageCompressionConcurrency":config.image_compression_concurrency})
    }

    pub fn schema() -> Value {
        let integer = json!({"type":"number","min":1,"max":MAX_SAFE_INTEGER,"step":1});
        let dimension = json!({"type":"number","min":1,"max":u32::MAX,"step":1});
        json!({"maxImageBytes":integer,
            "maxImagesPerMessage":integer,
            "maxMessageImageBytes":integer,
            "maxImagePixels":integer,
            "maxImageDimension":dimension,
            "normalizedImageMaxPixels":integer,
            "normalizedImageMaxDimension":dimension,
            "normalizedImageMaxBytes":integer,
            "requestImageMinShrinkFactor":{"type":"number","min":1.0+f64::EPSILON},
            "requestImageByteHeadroom":{"type":"number","min":f64::from_bits(1),"max":1},
            "imageCompressionConcurrency":{"type":"number","min":1,"max":MAX_CONCURRENCY,"step":1}})
    }

    pub fn normalization_policy(self) -> super::image_normalization::Policy {
        super::image_normalization::Policy {
            max_pixels: self.normalized_image_max_pixels,
            max_dimension: self.normalized_image_max_dimension,
            max_bytes: self.normalized_image_max_bytes,
        }
    }

    pub fn decode_limits(self) -> super::image_normalization::DecodeLimits {
        super::image_normalization::DecodeLimits {
            max_pixels: self.max_image_pixels,
            max_dimension: self.max_image_dimension,
        }
    }

    /// Call once around storage or request transformation from a blocking worker.
    pub fn with_compression<T>(self, f: impl FnOnce() -> Result<T, Error>) -> Result<T, Error> {
        self.validate().map_err(|_| invalid())?;
        let _transform = TRANSFORMS.acquire(self.image_compression_concurrency)?;
        f()
    }

    pub fn resize_policy(self) -> ResizePolicy {
        ResizePolicy {
            min_shrink_factor: self.request_image_min_shrink_factor,
            byte_headroom: self.request_image_byte_headroom,
        }
    }

    pub fn record(self) -> Value {
        json!({"transformVersion":TRANSFORM_VERSION,
            "requestImageMinShrinkFactor":self.request_image_min_shrink_factor,
            "requestImageByteHeadroom":self.request_image_byte_headroom,
            "imageCompressionConcurrency":self.image_compression_concurrency})
    }
}

struct CompressionState {
    next: u64,
    turn: u64,
    active: [usize; MAX_CONCURRENCY],
}

/// FIFO admission honors the narrower limits of active configuration snapshots.
struct CompressionGate {
    state: Mutex<CompressionState>,
    changed: Condvar,
}
struct CompressionPermit<'a> {
    gate: &'a CompressionGate,
    limit: usize,
}

impl CompressionGate {
    const fn new() -> Self {
        Self {
            state: Mutex::new(CompressionState {
                next: 0,
                turn: 0,
                active: [0; MAX_CONCURRENCY],
            }),
            changed: Condvar::new(),
        }
    }

    fn acquire(&self, limit: usize) -> Result<CompressionPermit<'_>, Error> {
        if !(1..=MAX_CONCURRENCY).contains(&limit) {
            return Err(invalid());
        }
        let mut state = self.state.lock().map_err(|_| malformed())?;
        let ticket = state.next;
        state.next = state.next.checked_add(1).ok_or_else(malformed)?;
        loop {
            let active: usize = state.active.iter().sum();
            if ticket == state.turn
                && active < limit
                && state
                    .active
                    .iter()
                    .enumerate()
                    .all(|(index, count)| *count == 0 || active < index + 1)
            {
                state.turn += 1;
                state.active[limit - 1] += 1;
                self.changed.notify_all();
                return Ok(CompressionPermit { gate: self, limit });
            }
            state = self.changed.wait(state).map_err(|_| malformed())?;
        }
    }
}

impl Drop for CompressionPermit<'_> {
    fn drop(&mut self) {
        if let Ok(mut state) = self.gate.state.lock() {
            state.active[self.limit - 1] -= 1;
            self.gate.changed.notify_all();
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize)]
pub(super) struct Target {
    pub width: u32,
    pub height: u32,
    pub max_image_bytes: usize,
    pub image_target_bytes: usize,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub(super) struct ResizePolicy {
    pub min_shrink_factor: f64,
    pub byte_headroom: f64,
}

#[derive(Debug)]
pub(super) struct RequestImage {
    pub attachment_id: String,
    pub variant_id: String,
    pub data: Vec<u8>,
    pub media_type: &'static str,
    pub width: u32,
    pub height: u32,
    pub has_alpha: bool,
}

impl RequestImage {
    pub fn raw_bytes(&self) -> u64 {
        self.data.len() as u64
    }
    pub fn encoded_bytes(&self) -> u64 {
        self.raw_bytes().div_ceil(3) * 4
    }
}

pub(super) fn preview_text(
    attachment: &Value,
    image: &RequestImage,
    source: Option<&str>,
) -> String {
    preview_text_for_dimensions(
        attachment,
        &image.attachment_id,
        (image.width, image.height),
        source,
    )
}

pub(super) fn preview_text_for_dimensions(
    attachment: &Value,
    id: &str,
    (width, height): (u32, u32),
    source: Option<&str>,
) -> String {
    let identity = super::image_access::identity(attachment, id);
    let preview = format!("Image {identity}; request preview {width}x{height}px.");
    if let Some(source) = source {
        preview + source
    } else {
        preview + " It may be resized or re-encoded; source dimensions, format, and byte size may differ."
    }
}

pub(super) fn image_parts(messages: &[Value]) -> impl Iterator<Item = &Value> {
    messages
        .iter()
        .filter(|message| matches!(message["role"].as_str(), Some("user" | "tool")))
        .flat_map(|message| message["content"].as_array().into_iter().flatten())
        .filter(|part| part["type"] == "image")
}

fn invalid() -> Error {
    Error(
        "INVALID_ATTACHMENT_REF",
        "Image request dimensions, byte limits or resize policy are invalid.",
    )
}
fn malformed() -> Error {
    Error(
        "INVALID_IMAGE",
        "Unable to decode or encode the request image.",
    )
}

/// Call from a blocking worker. Configured shared admission bounds simultaneous decoded rasters.
/// The caller owns retained-version memory and checks its aggregate request budget incrementally.
pub(super) fn prepare(
    profile: &Path,
    reference: &Reference,
    target: Target,
    config: Config,
) -> Result<RequestImage, Error> {
    config.validate().map_err(|_| invalid())?;
    let policy = config.resize_policy();
    validate(target, policy)?;
    config.with_compression(|| create(reference.read_verified(profile)?, target, policy))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Representation {
    Files,
    Inline,
    PiAi,
}

impl Representation {
    fn bytes(self, image: &RequestImage) -> u64 {
        match self {
            Self::Files => image.raw_bytes(),
            Self::Inline | Self::PiAi => image.encoded_bytes(),
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Files => "DeepSeek Files",
            Self::Inline => "DeepSeek inline",
            Self::PiAi => "pi-ai request",
        }
    }
}

/// Generate each identity once, charge every occurrence and release bytes once retention exceeds the budget.
/// A byte budget is required to bound retained payloads; all lengths are still measured before offload.
pub(super) fn prepare_batch(
    profile: &Path,
    references: &[Value],
    mut target: impl FnMut(&Reference) -> Target,
    config: Config,
    budget: super::image_offload::Budget,
    representation: Representation,
) -> io::Result<Vec<Arc<RequestImage>>> {
    config.validate()?;
    super::image_offload::required_prefix(&[], budget)?;
    if references.is_empty() {
        return Ok(Vec::new());
    }
    let limit = budget.max_bytes.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "Request image preparation requires a byte budget",
        )
    })?;
    let mut lengths = Vec::with_capacity(references.len());
    let mut computed: HashMap<String, (Value, u64)> = HashMap::new();
    let mut versions = Vec::new();
    let mut unique_bytes = 0u64;
    for attachment in references {
        let reference = Reference::from_value(attachment).map_err(io::Error::other)?;
        reference.encoded_bytes().map_err(io::Error::other)?;
        let mut metadata = serde_json::to_value(&reference).map_err(io::Error::other)?;
        metadata.as_object_mut().unwrap().remove("name");
        let id = metadata["attachmentId"].as_str().unwrap().to_owned();
        let size = if let Some((prior, size)) = computed.get(&id) {
            if prior != &metadata {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Repeated request image identity has conflicting metadata",
                ));
            }
            *size
        } else {
            let image = prepare(profile, &reference, target(&reference), config)
                .map_err(io::Error::other)?;
            let size = representation.bytes(&image);
            unique_bytes = unique_bytes.checked_add(size).ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "Request image bytes overflow")
            })?;
            if unique_bytes <= limit {
                versions.push(Arc::new(image));
            } else {
                versions.clear();
            }
            computed.insert(id, (metadata, size));
            size
        };
        lengths.push(size);
    }
    check_budget(&lengths, budget, representation)?;
    Ok(versions)
}

pub(super) fn check_budget(
    lengths: &[u64],
    budget: super::image_offload::Budget,
    representation: Representation,
) -> io::Result<()> {
    let count = super::image_offload::required_prefix(lengths, budget)?;
    if count == 0 {
        Ok(())
    } else {
        Err(super::model_failure::image_offload(
            count,
            representation.name(),
        ))
    }
}

fn validate(target: Target, policy: ResizePolicy) -> Result<(), Error> {
    if target.width == 0
        || target.height == 0
        || target.max_image_bytes == 0
        || target.max_image_bytes > MAX_IMAGE_BYTES
        || target.image_target_bytes == 0
        || target.image_target_bytes > target.max_image_bytes
        || !policy.min_shrink_factor.is_finite()
        || policy.min_shrink_factor <= 1.0
        || !policy.byte_headroom.is_finite()
        || policy.byte_headroom <= 0.0
        || policy.byte_headroom > 1.0
    {
        return Err(invalid());
    }
    Ok(())
}

fn create(
    source: VerifiedImage,
    target: Target,
    policy: ResizePolicy,
) -> Result<RequestImage, Error> {
    if source.width == 0 || source.height == 0 {
        return Err(malformed());
    }
    let max_alloc = u64::from(source.width)
        .checked_mul(u64::from(source.height))
        .and_then(|pixels| pixels.checked_mul(8))
        .ok_or_else(malformed)?;
    let mut reader = ImageReader::new(Cursor::new(&source.data))
        .with_guessed_format()
        .map_err(|_| malformed())?;
    let mut decode_limits = image::Limits::default();
    decode_limits.max_image_width = Some(source.width);
    decode_limits.max_image_height = Some(source.height);
    decode_limits.max_alloc = Some(max_alloc);
    reader.limits(decode_limits);
    let mut decoder = reader.into_decoder().map_err(|_| malformed())?;
    if decoder.dimensions() != (source.width, source.height) {
        return Err(malformed());
    }
    let orientation = decoder.orientation().map_err(|_| malformed())?;
    let metadata = decoder.icc_profile().map_err(|_| malformed())?.is_some()
        || decoder.exif_metadata().map_err(|_| malformed())?.is_some()
        || decoder.xmp_metadata().map_err(|_| malformed())?.is_some();
    let mut image = DynamicImage::from_decoder(decoder).map_err(|_| malformed())?;
    image.apply_orientation(orientation);
    let alpha = image.has_alpha();
    let normalized = !metadata
        && orientation == Orientation::NoTransforms
        && source.media_type != "image/gif"
        && matches!(image.color(), ColorType::Rgb8 | ColorType::Rgba8)
        && image.color_space() == Cicp::SRGB;
    let descriptor = serde_json::to_vec(&serde_json::json!({
        "transformVersion":TRANSFORM_VERSION,"attachmentId":source.attachment_id,
        "target":target,"resize":policy,"encoding":{"jpegQualities":JPEG_QUALITIES,
        "alpha":"webp-lossless","opaque":"jpeg","filter":"lanczos3","colourspace":"srgb","depth":8}
    }))
    .map_err(|_| invalid())?;
    if normalized
        && image.width() <= target.width
        && image.height() <= target.height
        && source.data.len() <= target.image_target_bytes
    {
        return Ok(finish(
            source.attachment_id,
            descriptor,
            source.data,
            source.media_type,
            image.width(),
            image.height(),
            alpha,
        ));
    }
    let color = if alpha {
        ColorType::Rgba8
    } else {
        ColorType::Rgb8
    };
    image
        .convert_color_space(Cicp::SRGB, Default::default(), color)
        .map_err(|_| malformed())?;
    let original = (image.width(), image.height());
    let mut dimensions = fit(original, target.width, target.height);
    loop {
        let scaled = if dimensions == original {
            None
        } else {
            Some(image.resize_exact(
                dimensions.0,
                dimensions.1,
                image::imageops::FilterType::Lanczos3,
            ))
        };
        let raster = scaled.as_ref().unwrap_or(&image);
        let encoded = encode(raster, alpha, target)?;
        if encoded.bytes <= target.max_image_bytes as u64 {
            return Ok(finish(
                source.attachment_id,
                descriptor,
                encoded.data,
                if alpha { "image/webp" } else { "image/jpeg" },
                dimensions.0,
                dimensions.1,
                alpha,
            ));
        }
        let edge = dimensions.0.max(dimensions.1);
        if edge == 1 {
            return Err(Error(
                "IMAGE_REQUEST_TOO_LARGE",
                "Image exceeds its hard request byte limit even at one pixel.",
            ));
        }
        let divisor = policy.min_shrink_factor.max(
            (encoded.bytes as f64 / (policy.byte_headroom * target.max_image_bytes as f64)).sqrt(),
        );
        let next = ((edge as f64 / divisor).floor() as u32)
            .max(1)
            .min(edge - 1);
        dimensions = fit(original, next, next);
    }
}

fn fit(source: (u32, u32), width: u32, height: u32) -> (u32, u32) {
    let scale = 1.0f64
        .min(width as f64 / source.0 as f64)
        .min(height as f64 / source.1 as f64);
    (
        (source.0 as f64 * scale).round().max(1.0).min(width as f64) as u32,
        (source.1 as f64 * scale)
            .round()
            .max(1.0)
            .min(height as f64) as u32,
    )
}

struct Encoded {
    data: Vec<u8>,
    bytes: u64,
}

/// Count the complete encoding while retaining at most the hard limit for a rejected candidate.
struct Bounded {
    data: Vec<u8>,
    bytes: u64,
    limit: usize,
}
impl Write for Bounded {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.bytes = self
            .bytes
            .checked_add(bytes.len() as u64)
            .ok_or_else(|| io::Error::other("request image byte count overflow"))?;
        let retained = bytes.len().min(self.limit.saturating_sub(self.data.len()));
        self.data.extend_from_slice(&bytes[..retained]);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn encode(image: &DynamicImage, alpha: bool, target: Target) -> Result<Encoded, Error> {
    let mut smallest: Option<Encoded> = None;
    for quality in JPEG_QUALITIES {
        let mut output = Bounded {
            data: Vec::new(),
            bytes: 0,
            limit: target.max_image_bytes,
        };
        if alpha {
            image::codecs::webp::WebPEncoder::new_lossless(&mut output)
                .write_image(
                    image.as_bytes(),
                    image.width(),
                    image.height(),
                    image.color().into(),
                )
                .map_err(|_| malformed())?;
        } else {
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut output, quality)
                .encode_image(image)
                .map_err(|_| malformed())?;
        }
        let candidate = Encoded {
            data: output.data,
            bytes: output.bytes,
        };
        if candidate.bytes <= target.image_target_bytes as u64 {
            return Ok(candidate);
        }
        if smallest
            .as_ref()
            .is_none_or(|best| candidate.bytes < best.bytes)
        {
            smallest = Some(candidate);
        }
        if alpha {
            break;
        }
    }
    smallest.ok_or_else(malformed)
}

fn finish(
    attachment_id: String,
    descriptor: Vec<u8>,
    data: Vec<u8>,
    media_type: &'static str,
    width: u32,
    height: u32,
    has_alpha: bool,
) -> RequestImage {
    let mut hash = Sha256::new();
    hash.update((descriptor.len() as u64).to_be_bytes());
    hash.update(descriptor);
    hash.update(&data);
    let digest = hash
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    RequestImage {
        attachment_id,
        variant_id: format!("sha256:{digest}"),
        data,
        media_type,
        width,
        height,
        has_alpha,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::attachments;
    use base64::{engine::general_purpose::STANDARD, Engine};

    fn stored(profile: &Path, alpha: bool, width: u32, height: u32) -> (Reference, Vec<u8>) {
        let image = if alpha {
            DynamicImage::new_rgba8(width, height)
        } else {
            DynamicImage::new_rgb8(width, height)
        };
        let mut bytes = Cursor::new(Vec::new());
        image.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
        let bytes = bytes.into_inner();
        let prepared = attachments::Prepared::new(vec![attachments::PromptPart::Image {
            media_type: attachments::Mime::Png,
            data: STANDARD.encode(&bytes),
            name: None,
        }])
        .unwrap();
        let reference = Reference::from_value(&prepared.content[0]["attachment"]).unwrap();
        prepared.objects.publish(profile).unwrap();
        (reference, bytes)
    }
    fn policy() -> Config {
        Config::default()
    }
    fn target(width: u32, height: u32) -> Target {
        Target {
            width,
            height,
            max_image_bytes: 32 * 1024 * 1024,
            image_target_bytes: 2 * 1024 * 1024,
        }
    }

    #[test]
    fn small_normalized_sources_are_unchanged_with_exact_wire_lengths() {
        let profile = tempfile::tempdir().unwrap();
        let (reference, bytes) = stored(profile.path(), false, 12, 7);
        let version = prepare(profile.path(), &reference, target(120, 70), policy()).unwrap();
        assert_eq!(version.data, bytes);
        assert_eq!((version.width, version.height), (12, 7));
        assert_eq!(version.raw_bytes(), bytes.len() as u64);
        assert_eq!(
            version.encoded_bytes(),
            STANDARD.encode(&bytes).len() as u64
        );
        assert_eq!(reference.read_verified(profile.path()).unwrap().data, bytes);
    }

    #[test]
    fn request_variants_are_deterministic_target_specific_and_never_mutate_the_original() {
        let profile = tempfile::tempdir().unwrap();
        let (reference, bytes) = stored(profile.path(), false, 160, 80);
        let first = prepare(profile.path(), &reference, target(40, 40), policy()).unwrap();
        let same = prepare(profile.path(), &reference, target(40, 40), policy()).unwrap();
        let different = prepare(profile.path(), &reference, target(20, 20), policy()).unwrap();
        assert_eq!(first.variant_id, same.variant_id);
        assert_eq!(first.data, same.data);
        assert_ne!(first.variant_id, different.variant_id);
        assert_eq!((first.width, first.height), (40, 20));
        assert_eq!(first.media_type, "image/jpeg");
        assert_eq!(reference.read_verified(profile.path()).unwrap().data, bytes);
        assert_eq!(
            image::load_from_memory(&first.data).unwrap().color(),
            ColorType::Rgb8
        );
    }

    #[test]
    fn alpha_survives_resizing_and_soft_target_exhaustion() {
        let profile = tempfile::tempdir().unwrap();
        let (reference, _) = stored(profile.path(), true, 80, 40);
        let mut spec = target(20, 20);
        spec.image_target_bytes = 1;
        let version = prepare(profile.path(), &reference, spec, policy()).unwrap();
        assert!(version.has_alpha);
        assert_eq!(version.media_type, "image/webp");
        let decoded = image::load_from_memory(&version.data).unwrap();
        assert_eq!(decoded.to_rgba8().get_pixel(0, 0).0[3], 0);
        assert!(
            version.raw_bytes() > spec.image_target_bytes as u64
                && version.raw_bytes() <= spec.max_image_bytes as u64
        );
    }

    #[test]
    fn impossible_hard_limits_fail_after_shrinking_and_invalid_policies_fail_before_io() {
        let profile = tempfile::tempdir().unwrap();
        let (reference, bytes) = stored(profile.path(), false, 80, 40);
        let spec = Target {
            width: 80,
            height: 40,
            max_image_bytes: 1,
            image_target_bytes: 1,
        };
        assert_eq!(
            prepare(profile.path(), &reference, spec, policy())
                .unwrap_err()
                .0,
            "IMAGE_REQUEST_TOO_LARGE"
        );
        let bad = Config {
            request_image_min_shrink_factor: 1.0,
            ..policy()
        };
        assert_eq!(
            prepare(Path::new("missing"), &reference, target(20, 20), bad)
                .unwrap_err()
                .0,
            "INVALID_ATTACHMENT_REF"
        );
        assert_eq!(reference.read_verified(profile.path()).unwrap().data, bytes);
    }

    #[test]
    fn hard_byte_limits_shrink_noisy_images_and_verify_the_returned_geometry() {
        let profile = tempfile::tempdir().unwrap();
        let pixels = image::RgbImage::from_fn(160, 80, |x, y| {
            image::Rgb([
                (x.wrapping_mul(197) ^ y.wrapping_mul(239)) as u8,
                (x.wrapping_mul(59) ^ y.wrapping_mul(131)) as u8,
                (x.wrapping_mul(251) ^ y.wrapping_mul(67)) as u8,
            ])
        });
        let mut bytes = Cursor::new(Vec::new());
        DynamicImage::ImageRgb8(pixels)
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        let bytes = bytes.into_inner();
        let prepared = attachments::Prepared::new(vec![attachments::PromptPart::Image {
            media_type: attachments::Mime::Png,
            data: STANDARD.encode(&bytes),
            name: None,
        }])
        .unwrap();
        let reference = Reference::from_value(&prepared.content[0]["attachment"]).unwrap();
        prepared.objects.publish(profile.path()).unwrap();
        let spec = Target {
            width: 160,
            height: 80,
            max_image_bytes: 1500,
            image_target_bytes: 1000,
        };
        let version = prepare(profile.path(), &reference, spec, policy()).unwrap();
        assert!(version.raw_bytes() <= 1500 && version.width < 160 && version.height < 80);
        let decoded = image::load_from_memory(&version.data).unwrap();
        assert_eq!(
            (decoded.width(), decoded.height()),
            (version.width, version.height)
        );
        assert_eq!(reference.read_verified(profile.path()).unwrap().data, bytes);
    }

    #[test]
    fn rejected_encodings_count_all_bytes_without_retaining_them() {
        let mut output = Bounded {
            data: Vec::new(),
            bytes: 0,
            limit: 3,
        };
        output.write_all(b"123456789").unwrap();
        assert_eq!(output.data, b"123");
        assert_eq!(output.bytes, 9);
    }

    #[test]
    fn attachment_configuration_resolves_defaults_and_rejects_invalid_native_controls() {
        assert_eq!(Config::parse(&json!({})).unwrap(), Config::default());
        assert_eq!(
            Config::parse(&Config::defaults()).unwrap(),
            Config::default()
        );
        for value in [
            json!(null),
            json!({"requestImageMinShrinkFactor":1}),
            json!({"requestImageMinShrinkFactor":"2"}),
            json!({"requestImageByteHeadroom":0}),
            json!({"requestImageByteHeadroom":1.01}),
            json!({"imageCompressionConcurrency":0}),
            json!({"imageCompressionConcurrency":9}),
            json!({"imageCompressionConcurrency":1.5}),
            json!({"unknown":true}),
        ] {
            assert!(Config::parse(&value).is_err(), "{value}");
        }
        for factor in [f64::NAN, f64::INFINITY] {
            assert!(Config {
                request_image_min_shrink_factor: factor,
                ..Config::default()
            }
            .validate()
            .is_err());
        }
        let configured=Config::parse(&json!({"requestImageMinShrinkFactor":1.5,"requestImageByteHeadroom":0.8,"imageCompressionConcurrency":3})).unwrap();
        assert_eq!(configured.resize_policy().min_shrink_factor, 1.5);
        assert_eq!(configured.image_compression_concurrency, 3);
        assert_eq!(
            configured.record(),
            json!({"transformVersion":TRANSFORM_VERSION,"requestImageMinShrinkFactor":1.5,"requestImageByteHeadroom":0.8,"imageCompressionConcurrency":3})
        );
    }

    #[test]
    fn storage_settings_resolve_pinned_defaults_and_keep_provider_policy_separate() {
        let config = Config::default();
        let defaults = Config::defaults();
        for (field, expected) in [
            ("maxImageBytes", 50 * 1024 * 1024),
            ("maxImagesPerMessage", 20),
            ("maxMessageImageBytes", 200 * 1024 * 1024),
            ("maxImagePixels", 64_000_000),
            ("maxImageDimension", 65_535),
            ("normalizedImageMaxPixels", 2048 * 2048),
            ("normalizedImageMaxDimension", 8192),
            ("normalizedImageMaxBytes", 4 * 1024 * 1024),
        ] {
            assert_eq!(defaults[field], json!(expected));
            assert_eq!(Config::schema()[field]["min"], json!(1));
            assert_eq!(Config::schema()[field]["step"], json!(1));
        }
        let source = config.decode_limits();
        assert_eq!(
            (source.max_pixels, source.max_dimension),
            (64_000_000, 65_535)
        );
        let normalized = config.normalization_policy();
        assert_eq!(normalized.max_pixels, 2048 * 2048);
        assert_eq!(normalized.max_dimension, 8192);
        assert_eq!(normalized.max_bytes, 4 * 1024 * 1024);
        let configured = Config::parse(&json!({
            "maxImageBytes":1, "maxImagesPerMessage":2, "maxMessageImageBytes":3,
            "maxImagePixels":4, "maxImageDimension":5,
            "normalizedImageMaxPixels":6, "normalizedImageMaxDimension":7,
            "normalizedImageMaxBytes":8
        }))
        .unwrap();
        assert_eq!(configured.max_image_bytes, 1);
        assert_eq!(configured.max_images_per_message, 2);
        assert_eq!(configured.max_message_image_bytes, 3);
        assert_eq!(configured.decode_limits().max_pixels, 4);
        assert_eq!(configured.decode_limits().max_dimension, 5);
        assert_eq!(configured.normalization_policy().max_pixels, 6);
        assert_eq!(configured.normalization_policy().max_dimension, 7);
        assert_eq!(configured.normalization_policy().max_bytes, 8);
        assert_eq!(configured.record(), config.record());
        assert_eq!(configured.resize_policy().min_shrink_factor, 1.1);
        assert_eq!(configured.resize_policy().byte_headroom, 0.95);
    }

    #[test]
    fn storage_settings_reject_nonpositive_fractional_and_unsafe_integers() {
        for field in [
            "maxImageBytes",
            "maxImagesPerMessage",
            "maxMessageImageBytes",
            "maxImagePixels",
            "maxImageDimension",
            "normalizedImageMaxPixels",
            "normalizedImageMaxDimension",
            "normalizedImageMaxBytes",
        ] {
            for invalid in [
                json!(0),
                json!(-1),
                json!(1.5),
                json!("1"),
                json!(true),
                json!(null),
                json!(MAX_SAFE_INTEGER + 1),
            ] {
                let mut value = json!({});
                value[field] = invalid;
                assert!(Config::parse(&value).is_err(), "{value}");
            }
        }
        for field in ["maxImageDimension", "normalizedImageMaxDimension"] {
            let mut value = json!({});
            value[field] = json!(u64::from(u32::MAX) + 1);
            assert!(Config::parse(&value).is_err(), "{value}");
        }
        let config = Config {
            max_images_per_message: 0,
            ..Config::default()
        };
        let mut invoked = false;
        assert!(config
            .with_compression(|| {
                invoked = true;
                Ok(())
            })
            .is_err());
        assert!(!invoked);
        assert_eq!(Config::default().with_compression(|| Ok(7)).unwrap(), 7);
    }

    #[test]
    fn stored_request_variants_ignore_new_source_and_normalization_admission_settings() {
        let profile = tempfile::tempdir().unwrap();
        let (reference, _) = stored(profile.path(), false, 12, 7);
        let first = prepare(profile.path(), &reference, target(12, 7), Config::default()).unwrap();
        let configured = Config {
            max_image_bytes: 1,
            max_images_per_message: 1,
            max_message_image_bytes: 1,
            max_image_pixels: 1,
            max_image_dimension: 1,
            normalized_image_max_pixels: 1,
            normalized_image_max_dimension: 1,
            normalized_image_max_bytes: 1,
            ..Config::default()
        };
        let second = prepare(profile.path(), &reference, target(12, 7), configured).unwrap();
        assert_eq!(first.variant_id, second.variant_id);
        assert_eq!(first.data, second.data);
    }

    #[test]
    fn shared_compression_admission_enforces_its_bound_and_releases_waiters() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let gate = Arc::new(CompressionGate::new());
        {
            let _first = gate.acquire(2).unwrap();
            let _second = gate.acquire(2).unwrap();
            assert_eq!(gate.state.lock().unwrap().active.iter().sum::<usize>(), 2);
        }
        let active = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let mut threads = Vec::new();
        for _ in 0..12 {
            let gate = Arc::clone(&gate);
            let active = Arc::clone(&active);
            let peak = Arc::clone(&peak);
            threads.push(std::thread::spawn(move || {
                let _permit = gate.acquire(2).unwrap();
                let count = active.fetch_add(1, Ordering::SeqCst) + 1;
                peak.fetch_max(count, Ordering::SeqCst);
                std::thread::sleep(std::time::Duration::from_millis(3));
                active.fetch_sub(1, Ordering::SeqCst);
            }));
        }
        for thread in threads {
            thread.join().unwrap();
        }
        assert!(peak.load(Ordering::SeqCst) <= 2);
        assert_eq!(active.load(Ordering::SeqCst), 0);
        assert_eq!(gate.state.lock().unwrap().active.iter().sum::<usize>(), 0);
    }

    #[test]
    fn narrower_active_configuration_keeps_its_bound_until_completion() {
        let gate = Arc::new(CompressionGate::new());
        let first = gate.acquire(1).unwrap();
        let (started, attempted) = std::sync::mpsc::channel();
        let (entered, admitted) = std::sync::mpsc::channel();
        let other = Arc::clone(&gate);
        let thread = std::thread::spawn(move || {
            started.send(()).unwrap();
            let _permit = other.acquire(8).unwrap();
            entered.send(()).unwrap();
        });
        attempted.recv().unwrap();
        assert!(admitted.try_recv().is_err());
        drop(first);
        admitted
            .recv_timeout(std::time::Duration::from_secs(1))
            .unwrap();
        thread.join().unwrap();
    }

    #[test]
    fn batches_deduplicate_transforms_but_charge_each_occurrence_for_its_representation() {
        let profile = tempfile::tempdir().unwrap();
        let (reference, bytes) = stored(profile.path(), false, 12, 7);
        let attachment = serde_json::to_value(&reference).unwrap();
        let refs = [attachment.clone(), attachment.clone()];
        let budget = super::super::image_offload::Budget {
            max_bytes: Some(bytes.len() as u64 * 2),
            ..Default::default()
        };
        let mut calls = 0;
        let versions = prepare_batch(
            profile.path(),
            &refs,
            |_| {
                calls += 1;
                target(12, 7)
            },
            Config::default(),
            budget,
            Representation::Files,
        )
        .unwrap();
        assert_eq!(calls, 1);
        assert_eq!(versions.len(), 1);
        let error = prepare_batch(
            profile.path(),
            &refs,
            |_| target(12, 7),
            Config::default(),
            budget,
            Representation::Inline,
        )
        .unwrap_err();
        let facts = super::super::model_failure::facts(&error);
        assert_eq!(facts["code"], super::super::image_offload::REQUIRED);
        assert_eq!(facts["offloadImages"], 1);
        let mut conflicting = attachment;
        conflicting["width"] = json!(13);
        assert_eq!(
            prepare_batch(
                profile.path(),
                &[refs[0].clone(), conflicting],
                |_| target(12, 7),
                Config::default(),
                budget,
                Representation::Files
            )
            .unwrap_err()
            .kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[test]
    fn oversized_batches_continue_measuring_unique_images_after_releasing_payloads() {
        let profile = tempfile::tempdir().unwrap();
        let (first, _) = stored(profile.path(), false, 12, 7);
        let (second, _) = stored(profile.path(), false, 13, 7);
        let refs = [
            serde_json::to_value(&first).unwrap(),
            serde_json::to_value(&second).unwrap(),
        ];
        let budget = super::super::image_offload::Budget {
            max_bytes: Some(0),
            ..Default::default()
        };
        let mut calls = 0;
        let error = prepare_batch(
            profile.path(),
            &refs,
            |_| {
                calls += 1;
                target(20, 20)
            },
            Config::default(),
            budget,
            Representation::Files,
        )
        .unwrap_err();
        assert_eq!(calls, 2);
        assert_eq!(
            super::super::model_failure::facts(&error)["offloadImages"],
            2
        );
        assert!(prepare_batch(
            Path::new("missing"),
            &[],
            |_| target(20, 20),
            Config::default(),
            Default::default(),
            Representation::PiAi
        )
        .unwrap()
        .is_empty());
        assert_eq!(
            prepare_batch(
                Path::new("missing"),
                &refs,
                |_| target(20, 20),
                Config::default(),
                Default::default(),
                Representation::PiAi
            )
            .unwrap_err()
            .kind(),
            io::ErrorKind::InvalidInput
        );
    }

    #[test]
    fn preview_identity_and_effective_policy_are_shared_across_transports() {
        let profile = tempfile::tempdir().unwrap();
        let (reference, _) = stored(profile.path(), false, 12, 7);
        let version =
            prepare(profile.path(), &reference, target(12, 7), Config::default()).unwrap();
        let attachment = serde_json::to_value(&reference).unwrap();
        let expected=format!("Image {}; request preview 12x7px. It may be resized or re-encoded; source dimensions, format, and byte size may differ.",version.attachment_id);
        assert_eq!(preview_text(&attachment, &version, None), expected);
        let mut named = attachment;
        named["name"] = json!("plot \"one\".png");
        assert!(preview_text(&named, &version, None).starts_with(&format!(
            "Image {} ({});",
            json!("plot \"one\".png"),
            version.attachment_id
        )));
        let other = prepare(
            profile.path(),
            &reference,
            target(12, 7),
            Config {
                image_compression_concurrency: 3,
                ..Config::default()
            },
        )
        .unwrap();
        assert_eq!(version.variant_id, other.variant_id);
    }
}
