//! Decoding files and bytes, scaled down to the size they are shown at.
//!
//! The header is read first: sizes are checked before any pixels are
//! allocated. A JPEG shown at half its size or less is decoded at reduced
//! scale (1/2, 1/4 or 1/8, in the IDCT), so a thumbnail of an 18 MP photo
//! decodes about 0.3 MP instead of 18. Everything else is decoded at full
//! size and then scaled down. Photos are turned upright as their EXIF
//! orientation says.

use std::io::Cursor;
use std::path::Path;

use image::metadata::Orientation;
use image::{DynamicImage, GrayImage, ImageDecoder, ImageFormat, ImageReader, Limits, RgbImage};
use shellous_types::Size;

use crate::{Fit, Image, ImageError, check_size, premultiply};

/// Most memory one decode may use for its pixels: 64 MP of RGBA. Bigger
/// images are refused before decoding (from the size in their header).
pub const MAX_DECODE_BYTES: u64 = 256 * 1024 * 1024;

impl Image {
    /// Decodes a JPEG, PNG or WebP file at full size. The format is taken
    /// from the contents, not the extension.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, ImageError> {
        decode(&std::fs::read(path)?, None)
    }

    /// Decodes a file and scales it down to the fewest pixels that still
    /// show it sharply in a `target`-sized box with `fit`: for
    /// [`Fit::Cover`] enough to cover the box, for [`Fit::Contain`] enough
    /// to fit inside it, for [`Fit::Fill`] exactly `target`. Never scales up.
    ///
    /// JPEGs at least twice the needed size are decoded at reduced scale:
    /// much faster, and with a fraction of the memory.
    pub fn open_scaled(path: impl AsRef<Path>, target: Size, fit: Fit) -> Result<Self, ImageError> {
        decode(&std::fs::read(path)?, Some((target, fit)))
    }

    /// Decodes an encoded image (JPEG, PNG or WebP) at full size.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, ImageError> {
        decode(bytes, None)
    }

    /// Decodes an encoded image, scaled like [`Image::open_scaled`].
    pub fn from_bytes_scaled(bytes: &[u8], target: Size, fit: Fit) -> Result<Self, ImageError> {
        decode(bytes, Some((target, fit)))
    }
}

fn reader(bytes: &[u8]) -> Result<ImageReader<Cursor<&[u8]>>, ImageError> {
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    let mut limits = Limits::default();
    limits.max_alloc = Some(MAX_DECODE_BYTES);
    reader.limits(limits);
    Ok(reader)
}

fn decode(bytes: &[u8], scale: Option<(Size, Fit)>) -> Result<Image, ImageError> {
    let reader = reader(bytes)?;
    let format = reader.format();
    // Reads the header only; pixels are decoded below, if at all.
    let mut decoder = reader.into_decoder()?;
    let (width, height) = decoder.dimensions();
    // Photos are often stored sideways, with an EXIF note on how to turn
    // them. Sizes from here on are as shown: upright.
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let source = oriented(Size::new(width, height), orientation);
    let wanted = scale.map(|(target, fit)| scaled_size(source, target, fit));

    // Half the source or less on both axes: the IDCT can do part of the
    // scaling, decoding a quarter of the pixels or fewer.
    if format == Some(ImageFormat::Jpeg)
        && let Some(want) = wanted
        && want.width * 2 <= source.width
        && want.height * 2 <= source.height
        // The stored pixels are not turned yet: ask for the stored shape.
        && let Some(image) = decode_jpeg_reduced(bytes, oriented(want, orientation))
    {
        return finish(image, orientation, wanted);
    }

    let full = u64::from(width) * u64::from(height) * 4;
    if full > MAX_DECODE_BYTES {
        return Err(ImageError::TooLarge { width, height });
    }
    finish(DynamicImage::from_decoder(decoder)?, orientation, wanted)
}

/// `size` as shown after turning by `orientation`: sides swapped for a
/// quarter turn. Its own inverse: it also maps a shown size back to the
/// stored one.
pub(crate) fn oriented(size: Size, orientation: Orientation) -> Size {
    match orientation {
        Orientation::Rotate90
        | Orientation::Rotate270
        | Orientation::Rotate90FlipH
        | Orientation::Rotate270FlipH => Size::new(size.height, size.width),
        Orientation::NoTransforms
        | Orientation::Rotate180
        | Orientation::FlipHorizontal
        | Orientation::FlipVertical => size,
    }
}

/// Decodes a JPEG at the smallest IDCT scale that still covers `want` on
/// both axes. `None` (the caller decodes at full size) for anything this
/// path does not handle: CMYK, 16-bit, or an error the full decoder
/// reports better.
fn decode_jpeg_reduced(bytes: &[u8], want: Size) -> Option<DynamicImage> {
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

/// Turns `image` upright, scales it down to `size` (if given and
/// different) and makes it premultiplied RGBA.
fn finish(
    mut image: DynamicImage,
    orientation: Orientation,
    size: Option<Size>,
) -> Result<Image, ImageError> {
    image.apply_orientation(orientation);
    let rgba = if image.color().has_alpha() {
        // Premultiplied before scaling: averaging straight alpha would mix
        // the (invisible) color of transparent pixels into the edges.
        let mut rgba = image.into_rgba8();
        premultiply(&mut rgba);
        downscale(DynamicImage::ImageRgba8(rgba), size).into_rgba8()
    } else {
        // Opaque: scaled in its own format (fewer bytes), alpha added after.
        downscale(image, size).into_rgba8()
    };
    let size = Size::new(rgba.width(), rgba.height());
    check_size(size)?;
    Ok(Image::from_premultiplied(size, rgba.into_raw()))
}

/// The size `source` scales down to for a `target` box with `fit`.
pub(crate) fn scaled_size(source: Size, target: Size, fit: Fit) -> Size {
    if source.is_empty() || target.is_empty() {
        return source;
    }
    let (sw, sh) = (f64::from(source.width), f64::from(source.height));
    let (tw, th) = (f64::from(target.width), f64::from(target.height));
    let (sx, sy) = match fit {
        Fit::Cover => {
            let s = (tw / sw).max(th / sh);
            (s, s)
        }
        Fit::Contain => {
            let s = (tw / sw).min(th / sh);
            (s, s)
        }
        Fit::Fill => (tw / sw, th / sh),
    };
    let side = |v: f64, s: f64| ((v * s.min(1.0)).round() as u32).max(1);
    Size::new(side(sw, sx), side(sh, sy))
}

/// Area-averaged downscale: each output pixel is the mean of the source
/// pixels it covers. No aliasing, and integer math on the 8-bit pixels: an
/// 18 MP photo scales in ~170 ms, 3x faster than a triangle filter, which
/// goes through a float copy of the image. Unchanged without a `size` or
/// at that size already.
fn downscale(image: DynamicImage, size: Option<Size>) -> DynamicImage {
    match size {
        Some(size) if size != Size::new(image.width(), image.height()) => {
            image.thumbnail_exact(size.width, size.height)
        }
        _ => image,
    }
}
