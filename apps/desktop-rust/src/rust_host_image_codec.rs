//! Static libwebp encoding of normalized sRGB pixels with bounded output ownership.

use super::attachments::Error;
use libwebp_sys::{self as webp, WebPConfig, WebPPicture};
use std::{ffi::c_int, mem::MaybeUninit};

const MAX_WEBP_DIMENSION: u32 = 16_383;
const MAX_OUTPUT_BYTES: usize = 32 * 1024 * 1024;

struct Picture(WebPPicture);

impl Drop for Picture {
    fn drop(&mut self) {
        // The initialized picture owns every buffer allocated by its import operation.
        unsafe { webp::WebPPictureFree(&mut self.0) };
    }
}

unsafe extern "C" fn write(data: *const u8, length: usize, picture: *const WebPPicture) -> c_int {
    // libwebp calls this synchronously while the stack-owned output and picture remain live.
    let output = unsafe { &mut *((*picture).custom_ptr as *mut Vec<u8>) };
    if length == 0 {
        return 1;
    }
    if data.is_null()
        || output
            .len()
            .checked_add(length)
            .is_none_or(|size| size > MAX_OUTPUT_BYTES)
        || output.try_reserve(length).is_err()
    {
        return 0;
    }
    output.extend_from_slice(unsafe { std::slice::from_raw_parts(data, length) });
    1
}

/// Encode tightly packed sRGB RGBA8 with lossy RGB and lossless alpha at WebP effort zero.
pub(super) fn encode_rgba(
    rgba: &[u8],
    width: u32,
    height: u32,
    quality: f32,
) -> Result<Vec<u8>, Error> {
    let expected = usize::try_from(width).ok().and_then(|width| {
        usize::try_from(height)
            .ok()?
            .checked_mul(width)?
            .checked_mul(4)
    });
    if width == 0
        || height == 0
        || width > MAX_WEBP_DIMENSION
        || height > MAX_WEBP_DIMENSION
        || expected != Some(rgba.len())
        || !quality.is_finite()
        || !(0.0..=100.0).contains(&quality)
    {
        return Err(failed());
    }
    let mut config = MaybeUninit::<WebPConfig>::uninit();
    let mut picture = MaybeUninit::<WebPPicture>::uninit();
    // Both constructors initialize their complete ABI-sized structures, including reserved fields.
    unsafe {
        if webp::WebPConfigInitInternal(
            config.as_mut_ptr(),
            webp::WebPPreset::WEBP_PRESET_DEFAULT,
            quality,
            webp::WEBP_ENCODER_ABI_VERSION as c_int,
        ) == 0
            || webp::WebPPictureInitInternal(
                picture.as_mut_ptr(),
                webp::WEBP_ENCODER_ABI_VERSION as c_int,
            ) == 0
        {
            return Err(failed());
        }
    }
    let mut config = unsafe { config.assume_init() };
    let mut picture = Picture(unsafe { picture.assume_init() });
    config.lossless = 0;
    config.method = 0;
    config.alpha_compression = 1;
    config.alpha_quality = 100;
    picture.0.width = width as c_int;
    picture.0.height = height as c_int;
    picture.0.use_argb = 1;
    let mut output = Vec::<u8>::new();
    picture.0.writer = Some(write);
    picture.0.custom_ptr = (&mut output as *mut Vec<u8>).cast();
    // Geometry and tightly packed byte length above bound every row read by libwebp.
    let encoded = unsafe {
        webp::WebPValidateConfig(&config) != 0
            && webp::WebPPictureImportRGBA(&mut picture.0, rgba.as_ptr(), (width * 4) as c_int) != 0
            && webp::WebPEncode(&config, &mut picture.0) != 0
    };
    if !encoded || output.is_empty() {
        return Err(failed());
    }
    Ok(output)
}

fn failed() -> Error {
    Error(
        "INVALID_IMAGE",
        "Image cannot be normalized to a supported representation.",
    )
}

/// Decode four JPEG components to non-inverted CMYK ink values for an ICC transform.
pub(super) fn decode_cmyk_jpeg(source: &[u8], width: u32, height: u32) -> Result<Vec<u8>, Error> {
    use zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions};
    let expected = usize::try_from(width)
        .ok()
        .and_then(|width| {
            usize::try_from(height)
                .ok()?
                .checked_mul(width)?
                .checked_mul(4)
        })
        .filter(|_| width != 0 && height != 0)
        .ok_or_else(failed)?;
    let options = DecoderOptions::default()
        .set_max_width(width as usize)
        .set_max_height(height as usize);
    let mut decoder = zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(source), options);
    decoder.decode_headers().map_err(|_| failed())?;
    let info = decoder.info().ok_or_else(failed)?;
    if (
        u32::from(info.width),
        u32::from(info.height),
        info.components,
    ) != (width, height, 4)
    {
        return Err(failed());
    }
    let colorspace = decoder.input_colorspace().ok_or_else(failed)?;
    if !matches!(colorspace, ColorSpace::CMYK | ColorSpace::YCCK) {
        return Err(failed());
    }
    let adobe = adobe_transform(source)?;
    decoder.set_options(options.jpeg_set_out_colorspace(colorspace));
    if decoder.output_buffer_size() != Some(expected) {
        return Err(failed());
    }
    let mut pixels = Vec::new();
    pixels.try_reserve_exact(expected).map_err(|_| failed())?;
    pixels.resize(expected, 0);
    decoder.decode_into(&mut pixels).map_err(|_| failed())?;
    match colorspace {
        ColorSpace::CMYK if adobe == Some(0) => {
            for value in &mut pixels {
                *value = 255 - *value;
            }
        }
        ColorSpace::CMYK if adobe.is_none() => {}
        ColorSpace::YCCK if adobe == Some(2) => {
            for pixel in pixels.chunks_exact_mut(4) {
                // Adobe YCCK stores YCbCr of non-inverted CMY and an inverted black component.
                let y = i32::from(pixel[0]) * 16_384 + 8_191;
                let cb = i32::from(pixel[1]) - 128;
                let cr = i32::from(pixel[2]) - 128;
                pixel[0] = ((y + cr * 22_970) >> 14).clamp(0, 255) as u8;
                pixel[1] = ((y - cr * 11_700 - cb * 5_638) >> 14).clamp(0, 255) as u8;
                pixel[2] = ((y + cb * 29_032) >> 14).clamp(0, 255) as u8;
                pixel[3] = 255 - pixel[3];
            }
        }
        _ => return Err(failed()),
    }
    Ok(pixels)
}

fn adobe_transform(source: &[u8]) -> Result<Option<u8>, Error> {
    if source.get(..2) != Some(&[0xff, 0xd8]) {
        return Err(failed());
    }
    let mut offset = 2;
    let mut transform = None;
    while source.get(offset) == Some(&0xff) {
        while source.get(offset) == Some(&0xff) {
            offset += 1;
        }
        let marker = *source.get(offset).ok_or_else(failed)?;
        offset += 1;
        if matches!(marker, 0xda | 0xd9) {
            return Ok(transform);
        }
        if marker == 1 || (0xd0..=0xd8).contains(&marker) {
            continue;
        }
        let length = source.get(offset..offset + 2).ok_or_else(failed)?;
        let length = usize::from(u16::from_be_bytes(length.try_into().unwrap()));
        let end = offset
            .checked_add(length)
            .filter(|end| length >= 2 && *end <= source.len())
            .ok_or_else(failed)?;
        let payload = &source[offset + 2..end];
        if marker == 0xee && payload.starts_with(b"Adobe") {
            let value = *payload.get(11).ok_or_else(failed)?;
            if transform.is_some_and(|previous| previous != value) {
                return Err(failed());
            }
            transform = Some(value);
        }
        offset = end;
    }
    Err(failed())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lossy_webp_preserves_alpha_at_each_normalization_quality() {
        let mut pixels = Vec::new();
        for y in 0..32u8 {
            for x in 0..32u8 {
                pixels.extend_from_slice(&[x * 7, y * 7, x.wrapping_mul(y), x * 8]);
            }
        }
        for quality in [85.0, 75.0, 60.0] {
            let bytes = encode_rgba(&pixels, 32, 32, quality).unwrap();
            assert_eq!(&bytes[..4], b"RIFF");
            assert_eq!(&bytes[8..12], b"WEBP");
            let mut offset = 12;
            let mut chunks = Vec::new();
            while offset + 8 <= bytes.len() {
                chunks.push(&bytes[offset..offset + 4]);
                let size =
                    u32::from_le_bytes(bytes[offset + 4..offset + 8].try_into().unwrap()) as usize;
                offset += 8 + size + size % 2;
            }
            assert!(chunks.contains(&b"VP8 ".as_slice()));
            assert!(chunks.contains(&b"ALPH".as_slice()));
            assert!(!chunks.contains(&b"VP8L".as_slice()));
            let decoded = image::load_from_memory(&bytes).unwrap().into_rgba8();
            assert_eq!(decoded.dimensions(), (32, 32));
            assert!(pixels
                .chunks_exact(4)
                .zip(decoded.pixels())
                .all(|(source, result)| source[3] == result[3]));
        }
    }

    #[test]
    fn invalid_geometry_and_quality_fail_before_native_reads() {
        for (width, height, pixels, quality) in [
            (0, 1, &[][..], 85.0),
            (1, 0, &[][..], 85.0),
            (1, 1, &[0u8; 3][..], 85.0),
            (16_384, 1, &[][..], 85.0),
            (1, 1, &[0u8; 4][..], f32::NAN),
            (1, 1, &[0u8; 4][..], 101.0),
        ] {
            assert!(encode_rgba(pixels, width, height, quality).is_err());
        }
    }

    fn constant_jpeg(samples: [u8; 4], adobe: Option<u8>) -> Vec<u8> {
        fn segment(bytes: &mut Vec<u8>, marker: u8, payload: &[u8]) {
            bytes.extend_from_slice(&[0xff, marker]);
            bytes.extend_from_slice(&((payload.len() + 2) as u16).to_be_bytes());
            bytes.extend_from_slice(payload);
        }
        let mut bytes = vec![0xff, 0xd8];
        if let Some(transform) = adobe {
            let mut payload = b"Adobe\0d\0\0\0\0".to_vec();
            payload.push(transform);
            segment(&mut bytes, 0xee, &payload);
        }
        let mut quantization = vec![0];
        quantization.extend_from_slice(&[1; 64]);
        segment(&mut bytes, 0xdb, &quantization);
        segment(
            &mut bytes,
            0xc0,
            &[
                8, 0, 1, 0, 1, 4, 1, 0x11, 0, 2, 0x11, 0, 3, 0x11, 0, 4, 0x11, 0,
            ],
        );
        let mut huffman = vec![0, 0, 0, 0, 12];
        huffman.extend_from_slice(&[0; 12]);
        huffman.extend(0..12);
        huffman.extend_from_slice(&[0x10, 1]);
        huffman.extend_from_slice(&[0; 15]);
        huffman.push(0);
        segment(&mut bytes, 0xc4, &huffman);
        segment(&mut bytes, 0xda, &[4, 1, 0, 2, 0, 3, 0, 4, 0, 0, 63, 0]);
        let mut bits = Vec::new();
        for sample in samples {
            let coefficient = (i32::from(sample) - 128) * 8;
            let category = 32 - coefficient.unsigned_abs().leading_zeros();
            for shift in (0..4).rev() {
                bits.push((category >> shift) as u8 & 1);
            }
            let amplitude = if coefficient < 0 {
                coefficient + (1 << category) - 1
            } else {
                coefficient
            };
            for shift in (0..category).rev() {
                bits.push((amplitude >> shift) as u8 & 1);
            }
            bits.push(0);
        }
        while bits.len() % 8 != 0 {
            bits.push(1);
        }
        for chunk in bits.chunks_exact(8) {
            let byte = chunk.iter().fold(0, |value, bit| value * 2 + bit);
            bytes.push(byte);
            if byte == 0xff {
                bytes.push(0);
            }
        }
        bytes.extend_from_slice(&[0xff, 0xd9]);
        bytes
    }

    #[test]
    fn cmyk_jpeg_preserves_ink_values_and_normalizes_adobe_inversion() {
        let samples = [0, 64, 128, 255];
        let plain = constant_jpeg(samples, None);
        assert_eq!(decode_cmyk_jpeg(&plain, 1, 1).unwrap(), samples);
        let adobe = constant_jpeg(samples, Some(0));
        assert_eq!(decode_cmyk_jpeg(&adobe, 1, 1).unwrap(), [255, 191, 127, 0]);
        assert!(decode_cmyk_jpeg(&adobe, 2, 1).is_err());
        assert!(decode_cmyk_jpeg(&adobe[..adobe.len() / 2], 1, 1).is_err());
    }

    #[test]
    fn adobe_ycck_becomes_non_inverted_cmyk_before_profile_conversion() {
        for (samples, expected) in [
            ([0, 128, 128, 255], [0, 0, 0, 0]),
            ([255, 128, 128, 0], [255, 255, 255, 255]),
            ([128, 128, 128, 155], [128, 128, 128, 100]),
            ([76, 85, 255, 200], [254, 0, 0, 55]),
        ] {
            let jpeg = constant_jpeg(samples, Some(2));
            assert_eq!(decode_cmyk_jpeg(&jpeg, 1, 1).unwrap(), expected);
        }
    }
}
