use std::cell::RefCell;

use swash::shape::ShapeContext;

use crate::font::Font;

thread_local! {
    /// Reused shaping buffers: a few KB, kept so laying out allocates little.
    static SHAPER: RefCell<ShapeContext> = RefCell::new(ShapeContext::new());
}

/// One visible glyph: its pen position (origin on the baseline), relative to
/// the text's top-left corner, in buffer pixels. The atlas entry says where
/// the bitmap sits relative to this point.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlacedGlyph {
    pub glyph: u16,
    pub x: f32,
    /// Baseline, y down.
    pub y: f32,
}

/// Text laid out once for a font, size and scale: what a text node caches.
///
/// Glyphs are positioned at buffer pixels (`size * scale`), the size they
/// are rasterized at, so text stays crisp at fractional scales. The measured
/// size is in logical pixels, for layout.
///
/// Laying out reads only the font's metrics, character map and shaping
/// tables, never glyph outlines.
#[derive(Debug, Clone)]
pub struct TextLayout {
    font: Font,
    /// Font size in buffer pixels.
    px: f32,
    glyphs: Vec<PlacedGlyph>,
    width: f32,
    height: f32,
}

impl TextLayout {
    /// Lays out `text` at `size` logical pixels for a surface at `scale`.
    /// The text is shaped: the font's kerning (`kern` and GPOS) and standard
    /// ligatures apply. `\n` starts a new line; there is no wrapping.
    pub fn new(text: &str, font: &Font, size: f32, scale: f32) -> Self {
        let px = (size * scale).max(1.0);
        let face = font.swash();
        let metrics = face.metrics(&[]).scale(px);
        let line = (metrics.ascent + metrics.descent + metrics.leading).max(1.0);

        let mut glyphs = Vec::with_capacity(text.len());
        let mut width = 0.0f32;
        let mut lines = 0usize;
        SHAPER.with(|shaper| {
            let mut ctx = shaper.borrow_mut();
            // An empty text is one empty line, so rows do not jump.
            for (i, line_text) in text.split('\n').enumerate() {
                lines = i + 1;
                if line_text.is_empty() {
                    continue;
                }
                let baseline = i as f32 * line + metrics.ascent;
                let mut pen = 0.0f32;
                let mut shaper = ctx.builder(face).size(px).build();
                shaper.add_str(line_text);
                shaper.shape_with(|cluster| {
                    // Whitespace draws nothing: no quad, no atlas lookup.
                    let blank = cluster.info.is_whitespace();
                    for g in cluster.glyphs {
                        if !blank {
                            glyphs.push(PlacedGlyph {
                                glyph: g.id,
                                x: pen + g.x,
                                y: baseline - g.y,
                            });
                        }
                        pen += g.advance;
                    }
                });
                width = width.max(pen);
            }
        });

        Self {
            font: font.clone(),
            px,
            glyphs,
            width: width / scale,
            height: lines as f32 * line / scale,
        }
    }

    /// Measured width, logical pixels.
    pub fn width(&self) -> f32 {
        self.width
    }

    /// Measured height (all lines), logical pixels.
    pub fn height(&self) -> f32 {
        self.height
    }

    pub fn glyphs(&self) -> &[PlacedGlyph] {
        &self.glyphs
    }

    pub fn font(&self) -> &Font {
        &self.font
    }

    /// Font size in buffer pixels.
    pub fn px(&self) -> f32 {
        self.px
    }
}
