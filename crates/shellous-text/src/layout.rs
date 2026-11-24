use fontdue::layout::{CoordinateSystem, Layout, LayoutSettings, TextStyle};

use crate::font::Font;

/// One visible glyph, positioned relative to the text's top-left corner.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlacedGlyph {
    pub glyph: u16,
    /// Bitmap top-left, buffer pixels.
    pub x: f32,
    pub y: f32,
}

/// Text laid out once for a font, size and scale: what a text node caches.
///
/// Glyphs are positioned at buffer pixels (`size * scale`), the size they
/// are rasterized at, so text stays crisp at fractional scales. The measured
/// size is in logical pixels, for layout.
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
    /// Kerning is applied; `\n` starts a new line. There is no wrapping.
    pub fn new(text: &str, font: &Font, size: f32, scale: f32) -> Self {
        let px = (size * scale).max(1.0);
        let mut layout = Layout::new(CoordinateSystem::PositiveYDown);
        layout.reset(&LayoutSettings::default());
        layout.append(&[font.fontdue()], &TextStyle::new(text, px, 0));

        let mut right = 0.0f32;
        let mut glyphs = Vec::with_capacity(layout.glyphs().len());
        for g in layout.glyphs() {
            let metrics = font.fontdue().metrics_indexed(g.key.glyph_index, px);
            // `x` is the bitmap's left edge; the pen started `xmin` before it.
            right = right.max(g.x - metrics.xmin as f32 + metrics.advance_width);
            if g.width > 0 && g.height > 0 {
                glyphs.push(PlacedGlyph { glyph: g.key.glyph_index, x: g.x, y: g.y });
            }
        }

        // Empty text keeps one line of height, so rows do not jump.
        let line = font.fontdue().horizontal_line_metrics(px).map_or(px, |m| m.new_line_size);
        let height = if text.is_empty() { line } else { layout.height().max(line) };

        Self { font: font.clone(), px, glyphs, width: right / scale, height: height / scale }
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
