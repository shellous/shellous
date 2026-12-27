//! Decoding files and bytes, scaled down to the size they are shown at.
//!
//! The header is read first: sizes are checked before any pixels are
//! allocated. Then, when the image is shown smaller than it is, each format
//! takes the cheapest way there it has:
//! - **JPEG**, shown at half its size or less: decoded at reduced scale
//!   (1/2, 1/4 or 1/8, in the IDCT), so a thumbnail of an 18 MP photo
//!   decodes about 0.3 MP instead of 18 ([`jpeg`]);
//! - **PNG**: scaled row by row as it decodes, so the full-size image is
//!   never held ([`png`]);
//! - **WebP**, and the cases the above do not handle (interlaced PNG, CMYK
//!   JPEG): decoded at full size, then scaled down.
//!
//! All of them scale the same way, in [`reduce`]: each output pixel is the
//! exact mean of the source area it covers, so no format aliases or comes
//! out softer than another. An 18 MP photo scales to a thumbnail in ~20 ms
//! (release build), about what reading its pixels once costs.
//!
//! Photos are turned upright as their EXIF orientation says, after scaling:
//! turning the small image is cheaper.

mod jpeg; // reduced-scale IDCT
mod png; // scaled while decoding
mod reduce; // area-averaged downscale, a row at a time
pub mod thumbnails; // the freedesktop thumbnail cache

use std::io::Cursor;
use std::path::Path;

use image::metadata::Orientation;
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits, RgbaImage};
use shellous_types::Size;

use self::reduce::{Reducer, to_rgba};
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
    /// The full-size image is never held for JPEGs at least twice the
    /// needed size (decoded at reduced scale: much faster, and a fraction of
    /// the memory) nor for PNGs (scaled while they decode).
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
    into_image(decode_rgba(bytes, scale)?)
}

/// The size `bytes` decodes to, upright, from the header alone.
fn shown_size(bytes: &[u8]) -> Result<Size, ImageError> {
    let mut decoder = reader(bytes)?.into_decoder()?;
    let (width, height) = decoder.dimensions();
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    Ok(oriented(Size::new(width, height), orientation))
}

/// Decodes `bytes`, scaled like [`Image::open_scaled`], into upright,
/// premultiplied RGBA.
fn decode_rgba(bytes: &[u8], scale: Option<(Size, Fit)>) -> Result<RgbaImage, ImageError> {
    let reader = reader(bytes)?;
    let format = reader.format();
    // Reads the header only; pixels are decoded below, if at all.
    let mut decoder = reader.into_decoder()?;
    let (width, height) = decoder.dimensions();
    let stored = Size::new(width, height);
    // Photos are often stored sideways, with an EXIF note on how to turn
    // them. The box is for the upright image; the pixels are scaled before
    // they are turned, so the size they scale to is in the stored shape.
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let wanted = scale
        .map(|(target, fit)| scaled_size(oriented(stored, orientation), target, fit))
        .map(|want| oriented(want, orientation))
        .filter(|&want| want != stored);

    // Half the source or less on both axes: the IDCT can do part of the
    // scaling, decoding a quarter of the pixels or fewer.
    if format == Some(ImageFormat::Jpeg)
        && let Some(want) = wanted
        && want.width * 2 <= width
        && want.height * 2 <= height
        && let Some(image) = jpeg::decode_reduced(bytes, want)
    {
        return Ok(finish(image, orientation, wanted));
    }

    let full = u64::from(width) * u64::from(height) * 4;
    if full > MAX_DECODE_BYTES {
        return Err(ImageError::TooLarge { width, height });
    }
    if format == Some(ImageFormat::Png)
        && let Some(want) = wanted
        && let Some(rgba) = png::decode_scaled(bytes, want)
    {
        return Ok(upright(rgba, orientation));
    }
    Ok(finish(DynamicImage::from_decoder(decoder)?, orientation, wanted))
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

/// Scales `image` down to `size` (stored shape, if given), makes it
/// premultiplied RGBA and turns it upright.
fn finish(image: DynamicImage, orientation: Orientation, size: Option<Size>) -> RgbaImage {
    let src = Size::new(image.width(), image.height());
    let size = size.unwrap_or(src);
    let rgba = match image {
        // Opaque: scaled with the samples it has (fewer bytes), alpha
        // added after.
        DynamicImage::ImageLuma8(gray) => scaled::<1>(gray.into_raw(), src, size),
        image if !image.color().has_alpha() => scaled::<3>(image.into_rgb8().into_raw(), src, size),
        // Premultiplied before scaling: averaging straight alpha would mix
        // the (invisible) color of transparent pixels into the edges.
        image => {
            let mut rgba = image.into_rgba8().into_raw();
            premultiply::<4>(&mut rgba);
            scaled::<4>(rgba, src, size)
        }
    };
    let rgba = RgbaImage::from_raw(size.width, size.height, rgba).expect("scaled to `size`");
    upright(rgba, orientation)
}

/// `pixels` of `C` samples, `src` in size, scaled down to `size`, as RGBA.
fn scaled<const C: usize>(pixels: Vec<u8>, src: Size, size: Size) -> Vec<u8> {
    if size == src {
        return to_rgba(pixels, C);
    }
    let mut reducer = Reducer::<C>::new(src, size);
    for row in pixels.chunks_exact(src.width as usize * C) {
        reducer.push_row(row);
    }
    to_rgba(reducer.finish().expect("every row was added"), C)
}

/// Turns premultiplied `rgba` upright.
fn upright(rgba: RgbaImage, orientation: Orientation) -> RgbaImage {
    if orientation == Orientation::NoTransforms {
        return rgba;
    }
    let mut image = DynamicImage::ImageRgba8(rgba);
    image.apply_orientation(orientation);
    image.into_rgba8()
}

/// Premultiplied `rgba` as an [`Image`].
fn into_image(rgba: RgbaImage) -> Result<Image, ImageError> {
    let size = Size::new(rgba.width(), rgba.height());
    check_size(size)?;
    Ok(Image::from_premultiplied(size, rgba.into_raw()))
}

/// How much `source` scales on each axis to fill a `target` box with `fit`
/// (above 1 to grow). Neither may be empty.
fn scale_factors(source: Size, target: Size, fit: Fit) -> (f64, f64) {
    let (sw, sh) = (f64::from(source.width), f64::from(source.height));
    let (tw, th) = (f64::from(target.width), f64::from(target.height));
    match fit {
        Fit::Cover => {
            let s = (tw / sw).max(th / sh);
            (s, s)
        }
        Fit::Contain => {
            let s = (tw / sw).min(th / sh);
            (s, s)
        }
        Fit::Fill => (tw / sw, th / sh),
    }
}

/// The size `source` scales down to for a `target` box with `fit`.
pub(crate) fn scaled_size(source: Size, target: Size, fit: Fit) -> Size {
    if source.is_empty() || target.is_empty() {
        return source;
    }
    let (sx, sy) = scale_factors(source, target, fit);
    let side = |v: u32, s: f64| ((f64::from(v) * s.min(1.0)).round() as u32).max(1);
    Size::new(side(source.width, sx), side(source.height, sy))
}
