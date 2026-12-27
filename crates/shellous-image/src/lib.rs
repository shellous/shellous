//! Images for shellous: decoding, downscaling, and handing pixels to the GPU.
//!
//! An [`Image`] is a cheap handle (clone it freely) to pixels in
//! premultiplied RGBA. The renderer uploads them to a texture the first time
//! the image is drawn, then frees the CPU copy: a shown image costs VRAM
//! only. The texture is freed when the last handle drops, and one texture
//! serves every surface that shows the image.
//!
//! Decode images at the size they are shown. A 4K wallpaper is 33 MB as
//! RGBA; scaled to a 256 px thumbnail it is 256 KB.
//! [`Image::open_scaled`] scales down while decoding:
//!
//! ```no_run
//! use shellous_image::{Fit, Image};
//! use shellous_types::Size;
//!
//! // Enough pixels to cover a 256x144 box; the aspect ratio is kept.
//! let thumb = Image::open_scaled("wall.jpg", Size::new(256, 144), Fit::Cover)?;
//! # Ok::<(), shellous_image::ImageError>(())
//! ```
//!
//! Decoding is CPU-bound and can take a while for large files: decode on
//! another thread (`Image` is `Send`) and hand the result to the UI.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};

use shellous_types::Size;

#[cfg(feature = "decode")]
mod decode;
#[cfg(feature = "decode")]
pub use decode::{MAX_DECODE_BYTES, thumbnails};

/// How an image fills a box of another aspect ratio.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Fit {
    /// Covers the whole box, keeping the aspect ratio; the overflow is cut
    /// off evenly on both sides. For wallpapers and thumbnails.
    #[default]
    Cover,
    /// Fits inside the box, keeping the aspect ratio; the rest of the box
    /// stays empty.
    Contain,
    /// Stretches to the box exactly.
    Fill,
}

/// Why an image could not be made.
#[derive(Debug, thiserror::Error)]
pub enum ImageError {
    #[error("reading image: {0}")]
    Io(#[from] std::io::Error),
    #[cfg(feature = "decode")]
    #[error("decoding image: {0}")]
    Decode(#[from] image::ImageError),
    #[error("image is {width}x{height}: sides must be 1 to {MAX_SIDE} pixels")]
    InvalidSize { width: u32, height: u32 },
    /// Decoding it would take more memory than [`MAX_DECODE_BYTES`].
    #[error("image is {width}x{height}: too large to decode")]
    TooLarge { width: u32, height: u32 },
    #[error("expected {expected} bytes of RGBA pixels, got {got}")]
    PixelCount { expected: usize, got: usize },
}

/// Largest side accepted. GLES 3.0 guarantees textures of 2048; desktop
/// GPUs take 16384.
pub const MAX_SIDE: u32 = 16384;

/// Ids fit in 24 bits: the renderer packs them next to the quad kind.
pub const MAX_ID: u32 = (1 << 24) - 1;

/// Decoded pixels: a handle to premultiplied RGBA8 owned by the renderer's
/// upload queue. Equal when they are the same image (not the same pixels).
#[derive(Clone)]
pub struct Image(Arc<Inner>);

struct Inner {
    id: u32,
    size: Size,
}

impl Image {
    /// An image from straight-alpha (not premultiplied) RGBA8 pixels, row
    /// by row from the top, `4 * width * height` bytes.
    pub fn from_rgba(size: Size, mut pixels: Vec<u8>) -> Result<Self, ImageError> {
        check_size(size)?;
        let expected = 4 * size.width as usize * size.height as usize;
        if pixels.len() != expected {
            return Err(ImageError::PixelCount { expected, got: pixels.len() });
        }
        premultiply::<4>(&mut pixels);
        Ok(Self::from_premultiplied(size, pixels))
    }

    /// `pixels` are premultiplied and of the right length.
    pub(crate) fn from_premultiplied(size: Size, pixels: Vec<u8>) -> Self {
        let id = next_id();
        registry().live.insert(id, Some(Pixels { size, data: pixels }));
        Self(Arc::new(Inner { id, size }))
    }

    /// Size in pixels.
    pub fn size(&self) -> Size {
        self.0.size
    }

    pub fn width(&self) -> u32 {
        self.0.size.width
    }

    pub fn height(&self) -> u32 {
        self.0.size.height
    }

    /// Identifies the image's pixels, and its texture once uploaded. Unique
    /// among live images; at most [`MAX_ID`].
    pub fn id(&self) -> u32 {
        self.0.id
    }
}

impl PartialEq for Image {
    fn eq(&self, other: &Self) -> bool {
        self.0.id == other.0.id
    }
}

impl Eq for Image {}

impl std::fmt::Debug for Image {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Image").field("id", &self.0.id).field("size", &self.0.size).finish()
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        let mut registry = registry();
        // Never drawn: its waiting pixels just go. Drawn: the renderer frees
        // its texture.
        if let Some(None) = registry.live.remove(&self.id) {
            registry.freed.push(self.id);
        }
    }
}

fn check_size(size: Size) -> Result<(), ImageError> {
    if size.is_empty() || size.width > MAX_SIDE || size.height > MAX_SIDE {
        return Err(ImageError::InvalidSize { width: size.width, height: size.height });
    }
    Ok(())
}

/// Straight to premultiplied alpha, in place, for pixels of `N` samples with
/// alpha last (RGBA, gray-alpha). Opaque pixels are unchanged.
fn premultiply<const N: usize>(pixels: &mut [u8]) {
    for px in pixels.as_chunks_mut::<N>().0 {
        let (color, alpha) = px.split_at_mut(N - 1);
        let a = u16::from(alpha[0]);
        if a == 255 {
            continue;
        }
        for c in color {
            // Rounded c * a / 255.
            let v = u16::from(*c) * a + 128;
            *c = ((v + (v >> 8)) >> 8) as u8;
        }
    }
}

fn next_id() -> u32 {
    static NEXT: AtomicU32 = AtomicU32::new(1);
    loop {
        let id = NEXT.fetch_add(1, Ordering::Relaxed) & MAX_ID;
        // 0 is never an image. After 16M images ids wrap; skip any still
        // in use (an image that lived through all of them).
        if id != 0 && !registry().live.contains_key(&id) {
            return id;
        }
    }
}

/// Every live image, and the uploaded ones dropped since the renderer
/// last looked.
struct Registry {
    /// By id. `Some`: pixels waiting for upload. `None`: uploaded, the
    /// renderer holds its texture.
    live: HashMap<u32, Option<Pixels>>,
    /// Uploaded images dropped since the renderer last looked.
    freed: Vec<u32>,
}

fn registry() -> MutexGuard<'static, Registry> {
    static REGISTRY: LazyLock<Mutex<Registry>> =
        LazyLock::new(|| Mutex::new(Registry { live: HashMap::new(), freed: Vec::new() }));
    // Nothing panics while holding the lock; recover anyway.
    REGISTRY.lock().unwrap_or_else(|e| e.into_inner())
}

/// Premultiplied RGBA8 pixels, row by row from the top.
#[derive(Debug)]
pub struct Pixels {
    pub size: Size,
    pub data: Vec<u8>,
}

/// The renderer's side: take pixels to upload, learn which textures to free.
pub mod upload {
    use super::{Pixels, registry};

    /// Takes image `id`'s pixels for uploading; the CPU copy is gone after
    /// this. `None` if they were taken already or the image is gone. Report
    /// the texture's end with [`take_freed`].
    pub fn take(id: u32) -> Option<Pixels> {
        registry().live.get_mut(&id)?.take()
    }

    /// Whether an uploaded image was dropped since the last [`take_freed`]:
    /// a texture is waiting to be freed.
    pub fn has_freed() -> bool {
        !registry().freed.is_empty()
    }

    /// Moves the ids of images dropped since the last call into `out`.
    /// Delete their textures, if any.
    pub fn take_freed(out: &mut Vec<u32>) {
        out.append(&mut registry().freed);
    }
}

#[cfg(test)]
mod tests;
