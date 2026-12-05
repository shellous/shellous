//! Glyph bitmaps packed into one 8-bit coverage image, uploaded to the GPU
//! as a texture. Each glyph is rasterized once per font, glyph and pixel
//! size; after that drawing it is a texture lookup.

use std::cell::RefCell;

use rustc_hash::FxHashMap;
use shellous_types::Rect;
use swash::scale::{Render, ScaleContext, Source};
use swash::zeno::Format;

use crate::font::Font;

/// Side of the atlas image. 1 MiB of coverage holds thousands of glyphs at
/// bar sizes.
pub const ATLAS_SIZE: u32 = 1024;
/// Empty pixels around each glyph, so linear sampling never bleeds.
const PADDING: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Key {
    font: u32,
    glyph: u16,
    px_bits: u32,
}

/// Where a glyph lives in the atlas.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AtlasEntry {
    /// Normalized `u0, v0, u1, v1`.
    pub uv: [f32; 4],
    /// Bitmap offset from the pen position: right, and up from the baseline.
    pub left: i32,
    pub top: i32,
    /// Bitmap size, pixels.
    pub width: u32,
    pub height: u32,
}

/// The atlas has no room for a new glyph. Call [`GlyphAtlas::reset`] and
/// request the glyphs again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AtlasFull;

struct Shelf {
    y: u32,
    height: u32,
    /// Next free x.
    x: u32,
}

pub struct GlyphAtlas {
    size: u32,
    pixels: Vec<u8>,
    /// `None`: the glyph has no pixels (space) or does not fit at all.
    entries: FxHashMap<Key, Option<AtlasEntry>>,
    shelves: Vec<Shelf>,
    /// Top of the unused area below the last shelf.
    next_y: u32,
    dirty: Option<Rect>,
    generation: u64,
    rasterized: u64,
    /// swash scaler state, reused across glyphs.
    scaler: ScaleContext,
}

impl GlyphAtlas {
    pub fn new(size: u32) -> Self {
        Self {
            size,
            pixels: vec![0; (size * size) as usize],
            entries: FxHashMap::default(),
            shelves: Vec::new(),
            next_y: 0,
            dirty: None,
            generation: 0,
            rasterized: 0,
            scaler: ScaleContext::new(),
        }
    }

    /// The glyph's atlas entry, rasterizing it on first use. `Ok(None)` for
    /// glyphs without pixels.
    pub fn glyph(
        &mut self,
        font: &Font,
        glyph: u16,
        px: f32,
    ) -> Result<Option<AtlasEntry>, AtlasFull> {
        let key = Key { font: font.id(), glyph, px_bits: px.to_bits() };
        if let Some(entry) = self.entries.get(&key) {
            return Ok(*entry);
        }

        // The outline is read from the font bytes here, the first time this
        // glyph is drawn at this size; nothing about it is kept but the
        // bitmap below.
        let mut scaler = self.scaler.builder(font.swash()).size(px).hint(false).build();
        let image =
            Render::new(&[Source::Outline]).format(Format::Alpha).render(&mut scaler, glyph);
        self.rasterized += 1;
        let Some(image) = image else {
            self.entries.insert(key, None);
            return Ok(None);
        };
        let placement = image.placement;
        let bitmap = image.data;
        let (w, h) = (placement.width, placement.height);
        if w == 0 || h == 0 {
            self.entries.insert(key, None);
            return Ok(None);
        }
        if w + 2 * PADDING > self.size || h + 2 * PADDING > self.size {
            tracing::warn!(glyph, px, "glyph larger than the atlas, skipped");
            self.entries.insert(key, None);
            return Ok(None);
        }

        let (x, y) = self.allocate(w + 2 * PADDING, h + 2 * PADDING).ok_or(AtlasFull)?;
        let (x, y) = (x + PADDING, y + PADDING);
        for row in 0..h {
            let src = (row * w) as usize;
            let dst = ((y + row) * self.size + x) as usize;
            self.pixels[dst..dst + w as usize].copy_from_slice(&bitmap[src..src + w as usize]);
        }
        self.mark_dirty(Rect::new(x as i32, y as i32, w, h));

        let s = self.size as f32;
        let entry = AtlasEntry {
            uv: [x as f32 / s, y as f32 / s, (x + w) as f32 / s, (y + h) as f32 / s],
            left: placement.left,
            top: placement.top,
            width: w,
            height: h,
        };
        self.entries.insert(key, Some(entry));
        Ok(Some(entry))
    }

    /// Shelf packing: glyphs of similar height share a row.
    fn allocate(&mut self, w: u32, h: u32) -> Option<(u32, u32)> {
        // The shortest shelf that fits wastes the least height.
        let best = self
            .shelves
            .iter_mut()
            .filter(|s| s.height >= h && s.x + w <= self.size)
            .min_by_key(|s| s.height);
        if let Some(shelf) = best {
            let at = (shelf.x, shelf.y);
            shelf.x += w;
            return Some(at);
        }
        if self.next_y + h > self.size {
            return None;
        }
        let y = self.next_y;
        self.next_y += h;
        self.shelves.push(Shelf { y, height: h, x: w });
        Some((0, y))
    }

    fn mark_dirty(&mut self, r: Rect) {
        self.dirty = Some(match self.dirty {
            None => r,
            Some(d) => {
                let x0 = d.x.min(r.x);
                let y0 = d.y.min(r.y);
                let x1 = (d.x + d.width as i32).max(r.x + r.width as i32);
                let y1 = (d.y + d.height as i32).max(r.y + r.height as i32);
                Rect::new(x0, y0, (x1 - x0) as u32, (y1 - y0) as u32)
            }
        });
    }

    /// Forgets every glyph. Entries handed out before are invalid; anything
    /// built from them must be rebuilt (see [`GlyphAtlas::generation`]).
    pub fn reset(&mut self) {
        tracing::debug!(glyphs = self.entries.len(), "glyph atlas full, resetting");
        self.entries.clear();
        self.shelves.clear();
        self.next_y = 0;
        self.generation += 1;
    }

    /// Changes on every [`GlyphAtlas::reset`].
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// The region written since the last call, to upload to the GPU.
    pub fn take_dirty(&mut self) -> Option<Rect> {
        self.dirty.take()
    }

    pub fn size(&self) -> u32 {
        self.size
    }

    /// Row-major coverage, `size * size` bytes.
    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    /// Glyphs rasterized so far (cache misses), for tests and profiling.
    pub fn rasterized(&self) -> u64 {
        self.rasterized
    }
}

thread_local! {
    static ATLAS: RefCell<GlyphAtlas> = RefCell::new(GlyphAtlas::new(ATLAS_SIZE));
}

/// The thread's shared atlas. All surfaces draw from it, so each glyph is
/// stored and uploaded once.
pub fn with_atlas<R>(f: impl FnOnce(&mut GlyphAtlas) -> R) -> R {
    ATLAS.with(|a| f(&mut a.borrow_mut()))
}
