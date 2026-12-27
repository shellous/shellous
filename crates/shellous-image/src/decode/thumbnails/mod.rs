//! The [freedesktop thumbnail cache]: `$XDG_CACHE_HOME/thumbnails`, shared
//! with file managers (Nautilus, Thunar, Dolphin, ...).
//!
//! A photo of 30 MB takes half a second or more to decode even at reduced
//! scale: every byte of it is entropy-coded and must be read. Its thumbnail
//! (a PNG of at most 1024 px) decodes in milliseconds. So thumbnails are
//! looked up first ([`lookup`]); on a miss, [`create`] decodes the original
//! once and saves one, at the smallest of the spec's sizes (128, 256, 512 or
//! 1024 px) that still shows the image sharply. Thumbnails a file manager
//! made are used too, and the other way round.
//!
//! A thumbnail is valid while its file's modification time is the one it
//! was made from: an edited file gets a new one. Files not much bigger than
//! their thumbnail are not cached (decoding them is about as fast), nor are
//! boxes bigger than 1024 px.
//!
//! [freedesktop thumbnail cache]: https://specifications.freedesktop.org/thumbnail-spec/latest/

mod md5;

use std::fs;
use std::io::{self, BufWriter, Cursor};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use image::RgbaImage;
use shellous_types::Size;

use super::{
    Reducer, decode, decode_rgba, into_image, scale_factors, scaled_size, shown_size, to_rgba,
};
use crate::{Fit, Image, ImageError};

/// The spec's sizes: a thumbnail fits in a square this big, in this folder.
const SIZES: [(u32, &str); 4] =
    [(128, "normal"), (256, "large"), (512, "x-large"), (1024, "xx-large")];

/// A cached thumbnail of `path` that shows it sharply in a `target` box
/// with `fit`, as PNG bytes for [`Image::from_bytes_scaled`]. `None` if
/// there is none, it is stale (the file changed since), or it is too small.
///
/// Blocking: reads the file system. Call it on a worker thread.
pub fn lookup(path: &Path, target: Size, fit: Fit) -> Option<Vec<u8>> {
    lookup_in(&root()?, path, target, fit)
}

/// Decodes `bytes`, the contents of `path` as last modified at `modified`,
/// scaled like [`Image::from_bytes_scaled`], and saves a thumbnail of it
/// for [`lookup`] to find next time. A thumbnail that cannot be saved is
/// logged, not an error. Files the cache is not for are only decoded.
///
/// Blocking: decodes, and writes the file system. Call it on a worker.
pub fn create(
    path: &Path,
    bytes: &[u8],
    modified: SystemTime,
    target: Size,
    fit: Fit,
) -> Result<Image, ImageError> {
    match root() {
        Some(root) => create_in(&root, path, bytes, modified, target, fit),
        None => decode(bytes, Some((target, fit))),
    }
}

/// `$XDG_CACHE_HOME/thumbnails`, or `~/.cache/thumbnails`.
fn root() -> Option<PathBuf> {
    let cache = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .or_else(|| std::env::home_dir().map(|home| home.join(".cache")))?;
    Some(cache.join("thumbnails"))
}

fn lookup_in(root: &Path, path: &Path, target: Size, fit: Fit) -> Option<Vec<u8>> {
    if target.is_empty() {
        return None;
    }
    let uri = file_uri(path)?;
    let modified = seconds(fs::metadata(path).ok()?.modified().ok()?)?;
    let name = file_name(&uri);
    // Smaller ones cannot cover the box.
    let longest = target.width.max(target.height);
    for (_, dir) in SIZES.iter().filter(|(side, _)| *side >= longest) {
        let Ok(bytes) = fs::read(root.join(dir).join(&name)) else { continue };
        match describe(&bytes) {
            Some(thumb)
                if thumb.uri == uri
                    && thumb.modified == Some(modified)
                    && sharp_enough(thumb.size, thumb.original, target, fit) =>
            {
                tracing::trace!(?path, dir, "thumbnail from the cache");
                return Some(bytes);
            }
            _ => {}
        }
    }
    None
}

fn create_in(
    root: &Path,
    path: &Path,
    bytes: &[u8],
    modified: SystemTime,
    target: Size,
    fit: Fit,
) -> Result<Image, ImageError> {
    let direct = || decode(bytes, Some((target, fit)));
    let (Some(uri), Some(modified)) = (file_uri(path), seconds(modified)) else { return direct() };
    // Never thumbnails of thumbnails.
    if target.is_empty() || path.starts_with(root) {
        return direct();
    }
    let shown = shown_size(bytes)?;
    let Some(&(side, dir)) = SIZES.iter().find(|(side, _)| {
        let thumb = scaled_size(shown, Size::new(*side, *side), Fit::Contain);
        sharp_enough(thumb, Some(shown), target, fit)
    }) else {
        return direct();
    };
    // Not much bigger than its thumbnail: decoding the file is about as
    // fast as decoding the thumbnail would be.
    let pixels = |s: Size| u64::from(s.width) * u64::from(s.height);
    if pixels(shown) < 4 * pixels(scaled_size(shown, Size::new(side, side), Fit::Contain)) {
        return direct();
    }

    let thumb = decode_rgba(bytes, Some((Size::new(side, side), Fit::Contain)))?;
    let about = Thumb { uri, modified: Some(modified), size: shown, original: Some(shown) };
    match save(&root.join(dir), &about, bytes.len(), &thumb) {
        Ok(()) => tracing::debug!(?path, dir, "thumbnail saved"),
        Err(error) => tracing::warn!(?path, %error, "cannot save thumbnail"),
    }

    // The image for the box, from the thumbnail.
    let src = Size::new(thumb.width(), thumb.height());
    let size = scaled_size(src, target, fit);
    let rgba = if size == src {
        thumb.into_raw()
    } else {
        let mut reducer = Reducer::<4>::new(src, size);
        for row in thumb.as_raw().chunks_exact(src.width as usize * 4) {
            reducer.push_row(row);
        }
        to_rgba(reducer.finish().expect("every row was added"), 4)
    };
    into_image(RgbaImage::from_raw(size.width, size.height, rgba).expect("scaled to `size`"))
}

/// Whether a `thumb`-sized thumbnail of an `original`-sized image (if
/// known) shows it as sharply in a `target` box with `fit` as the image
/// itself would: it holds the whole image, or needs no scaling up.
fn sharp_enough(thumb: Size, original: Option<Size>, target: Size, fit: Fit) -> bool {
    if thumb.is_empty() {
        return false;
    }
    if original.is_some_and(|o| o.width <= thumb.width && o.height <= thumb.height) {
        return true;
    }
    let (sx, sy) = scale_factors(thumb, target, fit);
    // Within half a pixel: the rounding of the thumbnail's own size.
    f64::from(thumb.width) * (sx - 1.0) <= 0.5 && f64::from(thumb.height) * (sy - 1.0) <= 0.5
}

/// What a thumbnail says about itself.
#[derive(Debug, PartialEq)]
struct Thumb {
    /// `Thumb::URI`: the file it shows.
    uri: String,
    /// `Thumb::MTime`: the file's modification time, in seconds.
    modified: Option<u64>,
    /// Its own size.
    size: Size,
    /// `Thumb::Image::Width` and `Height`: the file's size, if given.
    original: Option<Size>,
}

/// Reads a thumbnail's header and text chunks, not its pixels.
fn describe(png: &[u8]) -> Option<Thumb> {
    let reader = ::png::Decoder::new(Cursor::new(png)).read_info().ok()?;
    let info = reader.info();
    let latin1 = info.uncompressed_latin1_text.iter().map(|t| (t.keyword.clone(), t.text.clone()));
    let utf8 = info.utf8_text.iter().filter_map(|t| Some((t.keyword.clone(), t.get_text().ok()?)));
    let (mut uri, mut modified, mut width, mut height) = (None, None, None, None);
    for (key, text) in latin1.chain(utf8) {
        match key.as_str() {
            "Thumb::URI" => uri = Some(text),
            "Thumb::MTime" => modified = text.trim().parse().ok(),
            "Thumb::Image::Width" => width = text.trim().parse().ok(),
            "Thumb::Image::Height" => height = text.trim().parse().ok(),
            _ => {}
        }
    }
    Some(Thumb {
        uri: uri?,
        modified,
        size: Size::new(info.width, info.height),
        original: width.zip(height).map(|(w, h)| Size::new(w, h)),
    })
}

/// Writes `pixels` (premultiplied) as the thumbnail `thumb` describes, in
/// `dir`: to a temporary file first, so readers never see half of one.
fn save(dir: &Path, thumb: &Thumb, file_size: usize, pixels: &RgbaImage) -> io::Result<()> {
    fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    let name = file_name(&thumb.uri);
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let unique = NEXT.fetch_add(1, Ordering::Relaxed);
    let temp = dir.join(format!(".{name}.{}.{unique}.tmp", std::process::id()));
    let file = fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&temp)?;
    let written = encode(BufWriter::new(file), thumb, file_size, pixels)
        .and_then(|()| fs::rename(&temp, dir.join(&name)));
    if written.is_err() {
        let _ = fs::remove_file(&temp);
    }
    written
}

fn encode(
    out: impl io::Write,
    thumb: &Thumb,
    file_size: usize,
    pixels: &RgbaImage,
) -> io::Result<()> {
    let opaque = pixels.pixels().all(|p| p[3] == 255);
    let (color, data) = if opaque {
        let rgb = pixels.as_raw().as_chunks::<4>().0.iter().flat_map(|p| [p[0], p[1], p[2]]);
        (::png::ColorType::Rgb, rgb.collect())
    } else {
        (::png::ColorType::Rgba, unpremultiplied(pixels.as_raw()))
    };
    let mut encoder = ::png::Encoder::new(out, pixels.width(), pixels.height());
    encoder.set_color(color);
    encoder.set_depth(::png::BitDepth::Eight);
    encoder.set_compression(::png::Compression::Fast);
    let original = thumb.original.unwrap_or(thumb.size);
    let text = [
        ("Thumb::URI", thumb.uri.clone()),
        ("Thumb::MTime", thumb.modified.unwrap_or_default().to_string()),
        ("Thumb::Size", file_size.to_string()),
        ("Thumb::Image::Width", original.width.to_string()),
        ("Thumb::Image::Height", original.height.to_string()),
        ("Software", "shellous".to_owned()),
    ];
    for (key, value) in text {
        encoder.add_text_chunk(key.to_owned(), value).map_err(io::Error::other)?;
    }
    let mut writer = encoder.write_header().map_err(io::Error::other)?;
    writer.write_image_data(&data).map_err(io::Error::other)?;
    writer.finish().map_err(io::Error::other)
}

/// Premultiplied RGBA back to straight, which PNG stores.
fn unpremultiplied(rgba: &[u8]) -> Vec<u8> {
    let mut out = rgba.to_vec();
    for px in out.as_chunks_mut::<4>().0 {
        let a = u16::from(px[3]);
        if a == 0 || a == 255 {
            continue;
        }
        for c in &mut px[..3] {
            *c = ((u16::from(*c) * 255 + a / 2) / a).min(255) as u8;
        }
    }
    out
}

/// The cache file name for `uri`: the MD5 of it, in hex.
fn file_name(uri: &str) -> String {
    format!("{}.png", md5::hex(uri.as_bytes()))
}

/// `path` as a `file://` URI, escaped the way GLib does it (so the names
/// match those other programs use): bytes other than ASCII letters, digits
/// and ``!$&'()*+,-./:=@_~`` as `%XX`.
fn file_uri(path: &Path) -> Option<String> {
    let path = std::path::absolute(path).ok()?;
    let mut uri = String::from("file://");
    for &byte in path.as_os_str().as_bytes() {
        if byte.is_ascii_alphanumeric() || b"!$&'()*+,-./:=@_~".contains(&byte) {
            uri.push(char::from(byte));
        } else {
            uri.push_str(&format!("%{byte:02X}"));
        }
    }
    Some(uri)
}

fn seconds(time: SystemTime) -> Option<u64> {
    Some(time.duration_since(UNIX_EPOCH).ok()?.as_secs())
}

#[cfg(test)]
mod tests;
