//! Provider-independent image admission and metadata-free, fixed-geometry normalization.

use super::attachments::{Error, Mime};
use image::{
    metadata::{Cicp, Orientation},
    ColorType, DynamicImage, GenericImageView, ImageDecoder, ImageFormat, ImageReader,
};
use moxcms::{ColorProfile, DataColorSpace, Layout, TransformOptions};
use serde::{Deserialize, Serialize};
use std::io::Cursor;

const QUALITIES: [u8; 3] = [85, 75, 60];

#[derive(Clone, Copy, Debug)]
pub(super) struct DecodeLimits {
    pub max_pixels: u64,
    pub max_dimension: u32,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Policy {
    pub max_pixels: u64,
    pub max_dimension: u32,
    pub max_bytes: usize,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
pub(super) struct Dimensions {
    pub width: u32,
    pub height: u32,
}

pub(super) struct NormalizedImage {
    pub data: Vec<u8>,
    pub media_type: Mime,
    pub width: u32,
    pub height: u32,
    pub original_dimensions: Option<Dimensions>,
}

struct Decoded {
    image: DynamicImage,
    media_type: Mime,
    source: Dimensions,
    clean: bool,
    alpha: bool,
    icc: Option<Vec<u8>>,
    cmyk: bool,
    orientation: Orientation,
}

/// The caller enforces encoded source-byte limits and holds the shared transformation permit.
/// The byte target is soft: exhausting the quality ladder keeps its smallest fixed-size output.
pub(super) fn normalize(
    data: Vec<u8>,
    declared: Mime,
    limits: DecodeLimits,
    policy: Policy,
) -> Result<NormalizedImage, Error> {
    if limits.max_pixels == 0
        || limits.max_dimension == 0
        || policy.max_pixels == 0
        || policy.max_dimension == 0
        || policy.max_bytes == 0
    {
        return Err(Error(
            "INVALID_ATTACHMENT_REF",
            "Image normalization limits must be positive.",
        ));
    }
    let decoded = decode(&data, limits)?;
    if decoded.media_type != declared {
        return Err(Error(
            "IMAGE_TYPE_MISMATCH",
            "Declared image type does not match its bytes.",
        ));
    }
    let source = decoded.source;
    if decoded.clean
        && data.len() <= policy.max_bytes
        && u64::from(source.width) * u64::from(source.height) <= policy.max_pixels
        && source.width.max(source.height) <= policy.max_dimension
    {
        return Ok(NormalizedImage {
            data,
            media_type: declared,
            width: source.width,
            height: source.height,
            original_dimensions: None,
        });
    }
    let alpha = decoded.alpha;
    let mut image = to_srgb(
        decoded.image,
        decoded.icc.as_deref(),
        decoded.cmyk,
        &data,
        alpha,
        decoded.orientation,
    )?;
    let target = initial_dimensions(source, policy);
    if target != source {
        image = resize(image, target, alpha);
    }
    let dimensions = Dimensions {
        width: image.width(),
        height: image.height(),
    };
    let data = encode_ladder(&image, alpha, policy.max_bytes)?;
    let media_type = if alpha { Mime::Webp } else { Mime::Jpeg };
    let checked = decode(
        &data,
        DecodeLimits {
            max_pixels: policy.max_pixels,
            max_dimension: policy.max_dimension,
        },
    )
    .map_err(|_| write_error())?;
    if checked.media_type != media_type
        || checked.source != dimensions
        || !checked.clean
        || (checked.alpha != alpha && !(alpha && media_type == Mime::Webp && !checked.alpha))
    {
        return Err(write_error());
    }
    Ok(NormalizedImage {
        data,
        media_type,
        width: dimensions.width,
        height: dimensions.height,
        original_dimensions: (source != dimensions).then_some(source),
    })
}

fn decode(data: &[u8], limits: DecodeLimits) -> Result<Decoded, Error> {
    let mut reader = ImageReader::new(Cursor::new(data))
        .with_guessed_format()
        .map_err(|_| malformed())?;
    let media_type = match reader.format() {
        Some(ImageFormat::Png) => Mime::Png,
        Some(ImageFormat::Jpeg) => Mime::Jpeg,
        Some(ImageFormat::WebP) => Mime::Webp,
        Some(ImageFormat::Gif) => Mime::Gif,
        _ => return Err(malformed()),
    };
    let mut allocation = image::Limits::default();
    allocation.max_alloc = Some(
        limits
            .max_pixels
            .checked_mul(8)
            .and_then(|pixels| pixels.checked_add(data.len() as u64))
            .ok_or_else(malformed)?,
    );
    reader.limits(allocation);
    let mut decoder = reader.into_decoder().map_err(|_| malformed())?;
    let (width, height) = decoder.dimensions();
    if width == 0 || height == 0 {
        return Err(malformed());
    }
    if u64::from(width) * u64::from(height) > limits.max_pixels {
        return Err(Error(
            "IMAGE_TOO_MANY_PIXELS",
            "Image exceeds the configured decoded-pixel limit.",
        ));
    }
    if width.max(height) > limits.max_dimension {
        return Err(Error(
            "IMAGE_DIMENSION_TOO_LARGE",
            "Image exceeds the configured per-side pixel limit.",
        ));
    }
    let orientation = decoder.orientation().map_err(|_| malformed())?;
    let icc = decoder.icc_profile().map_err(|_| malformed())?;
    let exif = decoder.exif_metadata().map_err(|_| malformed())?;
    let xmp = decoder.xmp_metadata().map_err(|_| malformed())?;
    let flags = container_flags(data, media_type)?;
    let metadata = flags.metadata
        || icc.is_some()
        || exif.is_some()
        || xmp.is_some()
        || orientation != Orientation::NoTransforms;
    let mut image = DynamicImage::from_decoder(decoder).map_err(|_| malformed())?;
    image.apply_orientation(orientation);
    let source = Dimensions {
        width: image.width(),
        height: image.height(),
    };
    let alpha = image.has_alpha();
    let clean = media_type != Mime::Gif
        && !flags.animated
        && !metadata
        && !flags.cmyk
        && !flags.non_eight_bit
        && matches!(image.color(), ColorType::Rgb8 | ColorType::Rgba8)
        && image.color_space() == Cicp::SRGB;
    Ok(Decoded {
        image,
        media_type,
        source,
        clean,
        alpha,
        icc,
        cmyk: flags.cmyk,
        orientation,
    })
}

fn to_srgb(
    mut image: DynamicImage,
    icc: Option<&[u8]>,
    cmyk: bool,
    source: &[u8],
    alpha: bool,
    orientation: Orientation,
) -> Result<DynamicImage, Error> {
    if let Some(icc) = icc {
        let profile = ColorProfile::new_from_slice(icc).map_err(|_| write_error())?;
        let destination = ColorProfile::new_srgb();
        let output_layout = if alpha { Layout::Rgba } else { Layout::Rgb };
        let pixels = (image.width() as usize)
            .checked_mul(image.height() as usize)
            .ok_or_else(write_error)?;
        let channels = if alpha { 4 } else { 3 };
        let mut output = vec![0; pixels.checked_mul(channels).ok_or_else(write_error)?];
        if matches!(
            image.color(),
            ColorType::Rgb16 | ColorType::Rgba16 | ColorType::L16 | ColorType::La16
        ) {
            let (layout, input) = match profile.color_space {
                DataColorSpace::Rgb => {
                    if alpha {
                        (Layout::Rgba, image.to_rgba16().into_raw())
                    } else {
                        (Layout::Rgb, image.to_rgb16().into_raw())
                    }
                }
                DataColorSpace::Gray => {
                    if alpha {
                        (Layout::GrayAlpha, image.to_luma_alpha16().into_raw())
                    } else {
                        (Layout::Gray, image.to_luma16().into_raw())
                    }
                }
                _ => return Err(write_error()),
            };
            let mut converted = vec![0u16; output.len()];
            profile
                .create_transform_16bit(
                    layout,
                    &destination,
                    output_layout,
                    TransformOptions::default(),
                )
                .map_err(|_| write_error())?
                .transform(&input, &mut converted)
                .map_err(|_| write_error())?;
            for (target, value) in output.iter_mut().zip(converted) {
                *target = ((u32::from(value) + 128) / 257) as u8;
            }
            return image_from_pixels(output, image.width(), image.height(), alpha);
        }
        let transposed = matches!(
            orientation,
            Orientation::Rotate90
                | Orientation::Rotate270
                | Orientation::Rotate90FlipH
                | Orientation::Rotate270FlipH
        );
        let (stored_width, stored_height) = if transposed {
            (image.height(), image.width())
        } else {
            (image.width(), image.height())
        };
        let (layout, input) = match profile.color_space {
            DataColorSpace::Rgb if !cmyk => {
                if alpha {
                    (Layout::Rgba, image.to_rgba8().into_raw())
                } else {
                    (Layout::Rgb, image.to_rgb8().into_raw())
                }
            }
            DataColorSpace::Gray if !cmyk => {
                if alpha {
                    (Layout::GrayAlpha, image.to_luma_alpha8().into_raw())
                } else {
                    (Layout::Gray, image.to_luma8().into_raw())
                }
            }
            DataColorSpace::Cmyk if cmyk => (
                Layout::Rgba,
                super::image_codec::decode_cmyk_jpeg(source, stored_width, stored_height)
                    .map_err(|_| write_error())?,
            ),
            _ => return Err(write_error()),
        };
        profile
            .create_transform_8bit(
                layout,
                &destination,
                output_layout,
                TransformOptions::default(),
            )
            .map_err(|_| write_error())?
            .transform(&input, &mut output)
            .map_err(|_| write_error())?;
        return if cmyk {
            let mut converted = image_from_pixels(output, stored_width, stored_height, alpha)?;
            converted.apply_orientation(orientation);
            Ok(converted)
        } else {
            image_from_pixels(output, image.width(), image.height(), alpha)
        };
    }
    image
        .convert_color_space(
            Cicp::SRGB,
            Default::default(),
            if alpha {
                ColorType::Rgba8
            } else {
                ColorType::Rgb8
            },
        )
        .map_err(|_| write_error())?;
    Ok(image)
}

fn image_from_pixels(
    data: Vec<u8>,
    width: u32,
    height: u32,
    alpha: bool,
) -> Result<DynamicImage, Error> {
    if alpha {
        image::RgbaImage::from_raw(width, height, data)
            .map(DynamicImage::ImageRgba8)
            .ok_or_else(write_error)
    } else {
        image::RgbImage::from_raw(width, height, data)
            .map(DynamicImage::ImageRgb8)
            .ok_or_else(write_error)
    }
}

fn initial_dimensions(source: Dimensions, policy: Policy) -> Dimensions {
    let (width, height) = (source.width as f64, source.height as f64);
    let scale = (policy.max_pixels as f64 / (width * height))
        .sqrt()
        .min(1.0);
    let mut result = source;
    if scale < 1.0 {
        if source.width >= source.height {
            result.width = (width * scale).floor().max(1.0) as u32;
            result.height = (result.width as f64 * height / width).round().max(1.0) as u32;
            while u64::from(result.width) * u64::from(result.height) > policy.max_pixels
                && result.width > 1
            {
                result.width -= 1;
                result.height = (result.width as f64 * height / width).round().max(1.0) as u32;
            }
        } else {
            result.height = (height * scale).floor().max(1.0) as u32;
            result.width = (result.height as f64 * width / height).round().max(1.0) as u32;
            while u64::from(result.width) * u64::from(result.height) > policy.max_pixels
                && result.height > 1
            {
                result.height -= 1;
                result.width = (result.height as f64 * width / height).round().max(1.0) as u32;
            }
        }
    }
    let edge = result.width.max(result.height);
    if edge > policy.max_dimension {
        let factor = policy.max_dimension as f64 / edge as f64;
        result.width = (result.width as f64 * factor).floor().max(1.0) as u32;
        result.height = (result.height as f64 * factor).floor().max(1.0) as u32;
    }
    result
}

// Float samples keep low-alpha colors during interpolation without a full float copy of the source.
struct Premultiplied<'a>(&'a image::RgbaImage);

impl GenericImageView for Premultiplied<'_> {
    type Pixel = image::Rgba<f32>;

    fn dimensions(&self) -> (u32, u32) {
        self.0.dimensions()
    }

    fn get_pixel(&self, x: u32, y: u32) -> Self::Pixel {
        let pixel = self.0.get_pixel(x, y);
        let alpha = f32::from(pixel[3]) / 255.0;
        image::Rgba([
            f32::from(pixel[0]) / 255.0 * alpha,
            f32::from(pixel[1]) / 255.0 * alpha,
            f32::from(pixel[2]) / 255.0 * alpha,
            alpha,
        ])
    }
}

fn resize(image: DynamicImage, target: Dimensions, alpha: bool) -> DynamicImage {
    if !alpha {
        return image.resize(
            target.width,
            target.height,
            image::imageops::FilterType::Lanczos3,
        );
    }
    let pixels = image.into_rgba8();
    let scale = (target.width as f64 / pixels.width() as f64)
        .min(target.height as f64 / pixels.height() as f64);
    let width = (pixels.width() as f64 * scale)
        .round()
        .max(1.0)
        .min(target.width as f64) as u32;
    let height = (pixels.height() as f64 * scale)
        .round()
        .max(1.0)
        .min(target.height as f64) as u32;
    let filtered = image::imageops::resize(
        &Premultiplied(&pixels),
        width,
        height,
        image::imageops::FilterType::Lanczos3,
    );
    let mut output = image::RgbaImage::new(width, height);
    for (source, target) in filtered.pixels().zip(output.pixels_mut()) {
        let alpha = source[3].clamp(0.0, 1.0);
        for channel in 0..3 {
            target[channel] = if alpha > 0.0 {
                (source[channel] / alpha * 255.0).round().clamp(0.0, 255.0) as u8
            } else {
                0
            };
        }
        target[3] = (alpha * 255.0).round() as u8;
    }
    DynamicImage::ImageRgba8(output)
}

fn encode_ladder(image: &DynamicImage, alpha: bool, max_bytes: usize) -> Result<Vec<u8>, Error> {
    let mut smallest: Option<Vec<u8>> = None;
    let rgba = alpha.then(|| image.to_rgba8());
    for quality in QUALITIES {
        let candidate = if let Some(rgba) = &rgba {
            super::image_codec::encode_rgba(
                rgba.as_raw(),
                image.width(),
                image.height(),
                quality as f32,
            )
            .map_err(|_| write_error())?
        } else {
            let mut output = Vec::new();
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut output, quality)
                .encode_image(image)
                .map_err(|_| write_error())?;
            output
        };
        if candidate.len() <= max_bytes {
            return Ok(candidate);
        }
        if smallest
            .as_ref()
            .is_none_or(|previous| candidate.len() < previous.len())
        {
            smallest = Some(candidate);
        }
    }
    smallest.ok_or_else(write_error)
}

#[derive(Default)]
struct ContainerFlags {
    metadata: bool,
    animated: bool,
    cmyk: bool,
    non_eight_bit: bool,
}

// Decoder metadata APIs omit ordinary comments and IPTC; these bounded container walks prevent passthrough of them.
fn container_flags(data: &[u8], mime: Mime) -> Result<ContainerFlags, Error> {
    let mut flags = ContainerFlags::default();
    match mime {
        Mime::Png => {
            let mut position = 8usize;
            while position < data.len() {
                let header = data
                    .get(position..position.checked_add(8).ok_or_else(malformed)?)
                    .ok_or_else(malformed)?;
                let length = u32::from_be_bytes(header[..4].try_into().unwrap()) as usize;
                let end = position
                    .checked_add(length)
                    .and_then(|v| v.checked_add(12))
                    .ok_or_else(malformed)?;
                let chunk = data.get(position + 8..end - 4).ok_or_else(malformed)?;
                data.get(position..end).ok_or_else(malformed)?;
                match &header[4..8] {
                    b"tEXt" | b"zTXt" | b"iTXt" | b"eXIf" | b"iCCP" => flags.metadata = true,
                    b"acTL" => {
                        flags.animated = chunk
                            .get(..4)
                            .is_some_and(|n| u32::from_be_bytes(n.try_into().unwrap()) > 1);
                    }
                    b"IEND" => break,
                    _ => {}
                }
                position = end;
            }
        }
        Mime::Webp => {
            let mut position = 12usize;
            let mut frames = 0usize;
            while position < data.len() {
                let header = data
                    .get(position..position.checked_add(8).ok_or_else(malformed)?)
                    .ok_or_else(malformed)?;
                let length = u32::from_le_bytes(header[4..8].try_into().unwrap()) as usize;
                let end = position
                    .checked_add(8)
                    .and_then(|v| v.checked_add(length))
                    .ok_or_else(malformed)?;
                data.get(position + 8..end).ok_or_else(malformed)?;
                match &header[..4] {
                    b"ICCP" | b"EXIF" | b"XMP " => flags.metadata = true,
                    b"ANMF" => frames += 1,
                    _ => {}
                }
                position = end.checked_add(length % 2).ok_or_else(malformed)?;
            }
            flags.animated = frames > 1;
        }
        Mime::Jpeg => {
            let mut position = 2usize;
            while position < data.len() {
                if data[position] != 0xff {
                    return Err(malformed());
                }
                while data.get(position) == Some(&0xff) {
                    position += 1;
                }
                let marker = *data.get(position).ok_or_else(malformed)?;
                position += 1;
                if marker == 0xda || marker == 0xd9 {
                    break;
                }
                if marker == 0x01 || (0xd0..=0xd8).contains(&marker) {
                    continue;
                }
                let size = data
                    .get(position..position.checked_add(2).ok_or_else(malformed)?)
                    .ok_or_else(malformed)?;
                let length = u16::from_be_bytes(size.try_into().unwrap()) as usize;
                if length < 2 {
                    return Err(malformed());
                }
                let end = position.checked_add(length).ok_or_else(malformed)?;
                let payload = data.get(position + 2..end).ok_or_else(malformed)?;
                if marker == 0xfe
                    || marker == 0xe1
                    || marker == 0xed
                    || (marker == 0xe2 && payload.starts_with(b"ICC_PROFILE\0"))
                {
                    flags.metadata = true;
                }
                if (0xc0..=0xcf).contains(&marker) && !matches!(marker, 0xc4 | 0xc8 | 0xcc) {
                    flags.cmyk = payload.get(5) == Some(&4);
                    flags.non_eight_bit = payload.first() != Some(&8);
                }
                position = end;
            }
        }
        Mime::Gif => {}
    }
    Ok(flags)
}

fn malformed() -> Error {
    Error("INVALID_IMAGE", "Unsupported or malformed image data.")
}
fn write_error() -> Error {
    Error(
        "ATTACHMENT_WRITE_FAILED",
        "Unable to convert the image to single-frame 8-bit sRGB form.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageEncoder, Rgb, Rgba};

    fn limits() -> DecodeLimits {
        DecodeLimits {
            max_pixels: 64_000_000,
            max_dimension: 65_535,
        }
    }
    fn policy() -> Policy {
        Policy {
            max_pixels: 2048 * 2048,
            max_dimension: 8192,
            max_bytes: 4 * 1024 * 1024,
        }
    }
    fn png(image: &DynamicImage) -> Vec<u8> {
        let mut bytes = Cursor::new(Vec::new());
        image.write_to(&mut bytes, ImageFormat::Png).unwrap();
        bytes.into_inner()
    }
    fn rgb(width: u32, height: u32) -> DynamicImage {
        DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            width,
            height,
            Rgb([12, 200, 64]),
        ))
    }
    fn error(result: Result<NormalizedImage, Error>) -> &'static str {
        result.err().unwrap().0
    }

    #[test]
    fn clean_png_jpeg_and_webp_pass_through_byte_identically() {
        let image = rgb(6, 4);
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 85)
            .encode_image(&image)
            .unwrap();
        let webp =
            super::super::image_codec::encode_rgba(image.to_rgba8().as_raw(), 6, 4, 85.0).unwrap();
        for (data, mime) in [
            (png(&image), Mime::Png),
            (jpeg, Mime::Jpeg),
            (webp, Mime::Webp),
        ] {
            let normalized = normalize(data.clone(), mime, limits(), policy()).unwrap();
            assert_eq!(normalized.data, data);
            assert_eq!(normalized.media_type, mime);
            assert_eq!((normalized.width, normalized.height), (6, 4));
            assert_eq!(normalized.original_dimensions, None);
        }
    }

    #[test]
    fn pixel_budget_then_long_edge_is_inward_rounded_without_enlargement() {
        assert_eq!(
            initial_dimensions(
                Dimensions {
                    width: 10,
                    height: 40
                },
                Policy {
                    max_pixels: 100,
                    ..policy()
                }
            ),
            Dimensions {
                width: 5,
                height: 20
            }
        );
        assert_eq!(
            initial_dimensions(
                Dimensions {
                    width: 10,
                    height: 6
                },
                Policy {
                    max_dimension: 5,
                    ..policy()
                }
            ),
            Dimensions {
                width: 5,
                height: 3
            }
        );
        assert_eq!(
            initial_dimensions(
                Dimensions {
                    width: 8193,
                    height: 4
                },
                policy()
            ),
            Dimensions {
                width: 8192,
                height: 3
            }
        );
        let source = png(&rgb(10, 6));
        let first = normalize(
            source,
            Mime::Png,
            limits(),
            Policy {
                max_dimension: 5,
                ..policy()
            },
        )
        .unwrap();
        assert_eq!(first.media_type, Mime::Jpeg);
        assert_eq!((first.width, first.height), (5, 3));
        assert_eq!(
            first.original_dimensions,
            Some(Dimensions {
                width: 10,
                height: 6
            })
        );
        let second = normalize(
            first.data.clone(),
            first.media_type,
            limits(),
            Policy {
                max_dimension: 5,
                ..policy()
            },
        )
        .unwrap();
        assert_eq!(second.data, first.data);
        assert_eq!(second.original_dimensions, None);
    }

    #[test]
    fn byte_target_keeps_smallest_quality_without_shrinking_or_removing_alpha() {
        let mut state = 0x2545f491u32;
        let pixels = image::RgbaImage::from_fn(32, 32, |x, y| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            Rgba([
                state as u8,
                (state >> 8) as u8,
                (state >> 16) as u8,
                ((x + y) * 4) as u8,
            ])
        });
        let image = DynamicImage::ImageRgba8(pixels);
        let normalized = normalize(
            png(&image),
            Mime::Png,
            limits(),
            Policy {
                max_bytes: 1,
                ..policy()
            },
        )
        .unwrap();
        let smallest = QUALITIES
            .into_iter()
            .map(|quality| {
                super::super::image_codec::encode_rgba(image.as_bytes(), 32, 32, quality as f32)
                    .unwrap()
            })
            .min_by_key(Vec::len)
            .unwrap();
        assert_eq!(normalized.data.len(), smallest.len());
        assert_eq!((normalized.width, normalized.height), (32, 32));
        assert_eq!(normalized.media_type, Mime::Webp);
        assert!(normalized.data.len() > 1);
        let decoded = image::load_from_memory(&normalized.data)
            .unwrap()
            .to_rgba8();
        assert_eq!(decoded.get_pixel(0, 0)[3], 0);
        assert_eq!(normalized.original_dimensions, None);
        let opaque = rgb(32, 32);
        let normalized = normalize(
            png(&opaque),
            Mime::Png,
            limits(),
            Policy {
                max_bytes: 1,
                ..policy()
            },
        )
        .unwrap();
        assert_eq!(normalized.media_type, Mime::Jpeg);
        assert_eq!((normalized.width, normalized.height), (32, 32));
        assert!(normalized.data.len() > 1);
    }

    #[test]
    fn transparent_hidden_colors_do_not_bleed_into_resized_visible_pixels() {
        let pixels = image::RgbaImage::from_fn(2, 1, |x, _| {
            if x == 0 {
                Rgba([255, 0, 0, 255])
            } else {
                Rgba([0, 0, 255, 0])
            }
        });
        let resized = resize(
            DynamicImage::ImageRgba8(pixels),
            Dimensions {
                width: 1,
                height: 1,
            },
            true,
        )
        .into_rgba8();
        assert_eq!(resized.get_pixel(0, 0).0, [255, 0, 0, 128]);
    }

    #[test]
    fn orientation_and_comments_are_baked_and_removed_without_false_original_dimensions() {
        let image = rgb(4, 2);
        let mut bytes = Vec::new();
        let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 85);
        encoder
            .set_exif_metadata(vec![
                73, 73, 42, 0, 8, 0, 0, 0, 1, 0, 18, 1, 3, 0, 1, 0, 0, 0, 6, 0, 0, 0, 0, 0, 0, 0,
            ])
            .unwrap();
        encoder.encode_image(&image).unwrap();
        let normalized = normalize(bytes.clone(), Mime::Jpeg, limits(), policy()).unwrap();
        assert_ne!(normalized.data, bytes);
        assert_eq!((normalized.width, normalized.height), (2, 4));
        assert_eq!(normalized.original_dimensions, None);
        assert!(decode(&normalized.data, limits()).unwrap().clean);
        let mut commented = Vec::new();
        commented.extend_from_slice(&normalized.data[..2]);
        commented.extend_from_slice(&[0xff, 0xfe, 0, 6]);
        commented.extend_from_slice(b"note");
        commented.extend_from_slice(&normalized.data[2..]);
        let stripped = normalize(commented.clone(), Mime::Jpeg, limits(), policy()).unwrap();
        assert_ne!(stripped.data, commented);
        assert!(
            !container_flags(&stripped.data, Mime::Jpeg)
                .unwrap()
                .metadata
        );
    }

    #[test]
    fn animated_gif_is_first_frame_and_gray_and_sixteen_bit_png_are_normalized() {
        let red = image::RgbaImage::from_pixel(3, 2, Rgba([255, 0, 0, 255]));
        let blue = image::RgbaImage::from_pixel(3, 2, Rgba([0, 0, 255, 255]));
        let mut gif = Vec::new();
        {
            let mut encoder = image::codecs::gif::GifEncoder::new(&mut gif);
            encoder.encode_frame(image::Frame::new(red)).unwrap();
            encoder.encode_frame(image::Frame::new(blue)).unwrap();
        }
        let normalized = normalize(gif, Mime::Gif, limits(), policy()).unwrap();
        assert_eq!(normalized.media_type, Mime::Webp);
        let first = image::load_from_memory(&normalized.data).unwrap().to_rgb8();
        assert!(first.get_pixel(0, 0)[0] > 200 && first.get_pixel(0, 0)[2] < 40);
        for image in [
            DynamicImage::ImageLuma8(image::GrayImage::from_pixel(2, 1, image::Luma([128]))),
            DynamicImage::ImageRgb16(image::ImageBuffer::from_pixel(
                2,
                1,
                image::Rgb([3000u16, 32000, 60000]),
            )),
            DynamicImage::ImageRgba16(image::ImageBuffer::from_pixel(
                2,
                1,
                image::Rgba([3000u16, 32000, 60000, 32000]),
            )),
        ] {
            let alpha = image.has_alpha();
            let source = png(&image);
            let normalized = normalize(source.clone(), Mime::Png, limits(), policy()).unwrap();
            assert_ne!(normalized.data, source);
            assert_eq!(
                normalized.media_type,
                if alpha { Mime::Webp } else { Mime::Jpeg }
            );
            assert!(decode(&normalized.data, limits()).unwrap().clean);
            assert_eq!(normalized.original_dimensions, None);
        }
    }

    #[test]
    fn icc_is_converted_to_srgb_before_profile_removal_for_eight_and_sixteen_bit() {
        let profile = ColorProfile::new_display_p3().encode().unwrap();
        let image =
            DynamicImage::ImageRgb8(image::RgbImage::from_pixel(4, 2, Rgb([128, 200, 100])));
        let converted = to_srgb(
            image.clone(),
            Some(&profile),
            false,
            &[],
            false,
            Orientation::NoTransforms,
        )
        .unwrap()
        .to_rgb8();
        assert!(converted.get_pixel(0, 0)[0] < 120);
        let image16 = DynamicImage::ImageRgb16(image::ImageBuffer::from_pixel(
            4,
            2,
            image::Rgb([128u16 * 257, 200 * 257, 100 * 257]),
        ));
        let converted16 = to_srgb(
            image16,
            Some(&profile),
            false,
            &[],
            false,
            Orientation::NoTransforms,
        )
        .unwrap()
        .to_rgb8();
        for (a, b) in converted
            .get_pixel(0, 0)
            .0
            .into_iter()
            .zip(converted16.get_pixel(0, 0).0)
        {
            assert!(a.abs_diff(b) <= 1);
        }
        let mut encoded = Vec::new();
        let mut encoder = image::codecs::png::PngEncoder::new(&mut encoded);
        encoder.set_icc_profile(profile).unwrap();
        encoder
            .write_image(image.as_bytes(), 4, 2, image.color().into())
            .unwrap();
        let normalized = normalize(encoded, Mime::Png, limits(), policy()).unwrap();
        assert_eq!(normalized.media_type, Mime::Jpeg);
        assert!(decode(&normalized.data, limits()).unwrap().clean);
    }

    #[test]
    fn admission_checks_header_limits_and_full_decode_before_any_normalization() {
        let source = png(&rgb(4, 2));
        assert_eq!(
            error(normalize(Vec::new(), Mime::Png, limits(), policy())),
            "INVALID_IMAGE"
        );
        assert_eq!(
            error(normalize(
                source[..35].to_vec(),
                Mime::Png,
                limits(),
                policy()
            )),
            "INVALID_IMAGE"
        );
        assert_eq!(
            error(normalize(source.clone(), Mime::Jpeg, limits(), policy())),
            "IMAGE_TYPE_MISMATCH"
        );
        assert_eq!(
            error(normalize(
                source.clone(),
                Mime::Png,
                DecodeLimits {
                    max_pixels: 7,
                    ..limits()
                },
                policy()
            )),
            "IMAGE_TOO_MANY_PIXELS"
        );
        assert_eq!(
            error(normalize(
                source,
                Mime::Png,
                DecodeLimits {
                    max_dimension: 3,
                    ..limits()
                },
                policy()
            )),
            "IMAGE_DIMENSION_TOO_LARGE"
        );
    }
}
