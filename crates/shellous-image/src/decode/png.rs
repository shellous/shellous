//! PNGs scaled down while they decode, one row at a time.
//!
//! PNG has no way to decode at a lower resolution, but its rows come out
//! one by one: each is folded into the scaled image as it arrives, so the
//! full-size image is never held. A 24 MP PNG shown as a thumbnail needs a
//! few hundred KB instead of 96 MB.

use std::io::Cursor;

use image::RgbaImage;
use png::{ColorType, Decoder, Limits, Reader, Transformations};
use shellous_types::Size;

use super::MAX_DECODE_BYTES;
use super::reduce::{Reducer, to_rgba};
use crate::premultiply;

/// Decodes a PNG scaled to `want` (as stored, not yet turned), premultiplied.
/// `None` (the caller decodes at full size) for what this path does not
/// handle: interlaced files, whose rows come in seven passes, and errors,
/// which the full decoder reports better.
pub(super) fn decode_scaled(bytes: &[u8], want: Size) -> Option<RgbaImage> {
    let limits = Limits { bytes: MAX_DECODE_BYTES as usize };
    let mut decoder = Decoder::new_with_limits(Cursor::new(bytes), limits);
    // Palettes and low bit depths to 8-bit gray or RGB, transparency to
    // alpha, 16-bit to 8: one row layout per channel count.
    decoder.set_transformations(Transformations::EXPAND | Transformations::STRIP_16);
    let mut reader = decoder
        .read_info()
        .inspect_err(|error| tracing::debug!(%error, "scaled PNG decode failed: decoding in full"))
        .ok()?;
    let info = reader.info();
    if info.interlaced {
        return None;
    }
    let src = Size::new(info.width, info.height);
    if want.is_empty() || want.width > src.width || want.height > src.height {
        return None;
    }
    let pixels = match reader.output_color_type().0 {
        ColorType::Grayscale => scale::<1>(&mut reader, src, want),
        ColorType::GrayscaleAlpha => scale::<2>(&mut reader, src, want),
        ColorType::Rgb => scale::<3>(&mut reader, src, want),
        ColorType::Rgba => scale::<4>(&mut reader, src, want),
        ColorType::Indexed => None, // expanded to RGB(A) above
    }?;
    tracing::trace!(?src, ?want, "PNG scaled while decoding");
    RgbaImage::from_raw(want.width, want.height, pixels)
}

/// Rows of `C` samples (alpha last when even) into premultiplied RGBA at `want`.
fn scale<const C: usize>(
    reader: &mut Reader<Cursor<&[u8]>>,
    src: Size,
    want: Size,
) -> Option<Vec<u8>> {
    let has_alpha = matches!(C, 2 | 4);
    let mut reducer = Reducer::<C>::new(src, want);
    let mut premultiplied = Vec::new();
    loop {
        match reader.next_row() {
            Ok(Some(row)) if has_alpha => {
                premultiplied.clear();
                premultiplied.extend_from_slice(row.data());
                premultiply::<C>(&mut premultiplied);
                reducer.push_row(&premultiplied);
            }
            Ok(Some(row)) => reducer.push_row(row.data()),
            Ok(None) => break,
            Err(error) => {
                tracing::debug!(%error, "scaled PNG decode failed: decoding in full");
                return None;
            }
        }
    }
    Some(to_rgba(reducer.finish()?, C))
}
