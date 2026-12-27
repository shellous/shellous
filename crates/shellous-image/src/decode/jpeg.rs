//! JPEGs decoded at reduced scale, in the IDCT.

use std::io::Cursor;

use image::{DynamicImage, GrayImage, RgbImage};
use shellous_types::Size;

use super::MAX_DECODE_BYTES;

/// Decodes a JPEG at the smallest IDCT scale (1/2, 1/4 or 1/8) that still
/// covers `want` on both axes. `None` (the caller decodes at full size) for
/// anything this path does not handle: CMYK, 16-bit, or an error the full
/// decoder reports better.
pub(super) fn decode_reduced(bytes: &[u8], want: Size) -> Option<DynamicImage> {
    let mut decoder = jpeg_decoder::Decoder::new(Cursor::new(bytes));
    decoder.set_max_decoding_buffer_size(MAX_DECODE_BYTES as usize);
    let side = |v: u32| u16::try_from(v).unwrap_or(u16::MAX);
    let (w, h) = decoder.scale(side(want.width), side(want.height)).ok()?;
    let (w, h) = (u32::from(w), u32::from(h));
    // The scale only promises to cover one axis.
    if w < want.width || h < want.height {
        tracing::debug!(?want, w, h, "reduced JPEG scale too small: decoding at full size");
        return None;
    }
    let pixels = decoder
        .decode()
        .inspect_err(
            |error| tracing::debug!(%error, "reduced JPEG decode failed: decoding at full size"),
        )
        .ok()?;
    tracing::trace!(?want, w, h, "JPEG decoded at reduced scale");
    match decoder.info()?.pixel_format {
        jpeg_decoder::PixelFormat::RGB24 => {
            RgbImage::from_raw(w, h, pixels).map(DynamicImage::ImageRgb8)
        }
        jpeg_decoder::PixelFormat::L8 => {
            GrayImage::from_raw(w, h, pixels).map(DynamicImage::ImageLuma8)
        }
        jpeg_decoder::PixelFormat::CMYK32 | jpeg_decoder::PixelFormat::L16 => None,
    }
}
