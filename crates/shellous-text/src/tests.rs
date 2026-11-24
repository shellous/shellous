//! Font-dependent tests run only when `SHELLOUS_TEST_FONT` names a font file.

use crate::*;

fn test_font() -> Option<Font> {
    let path = std::env::var_os("SHELLOUS_TEST_FONT")?;
    Some(Font::from_path(path).expect("SHELLOUS_TEST_FONT is a readable font"))
}

#[test]
fn width_grows_with_text_and_scale() {
    let Some(font) = test_font() else { return };
    let short = TextLayout::new("12:00", &font, 14.0, 1.0);
    let long = TextLayout::new("12:00 Monday", &font, 14.0, 1.0);
    assert!(long.width() > short.width());
    assert!(short.height() > 0.0);

    // Logical size barely changes with scale; glyphs get bigger.
    let scaled = TextLayout::new("12:00", &font, 14.0, 2.0);
    assert!((scaled.width() - short.width()).abs() < 1.0);
    assert_eq!(scaled.px(), 28.0);
}

#[test]
fn empty_text_keeps_line_height() {
    let Some(font) = test_font() else { return };
    let empty = TextLayout::new("", &font, 14.0, 1.0);
    assert_eq!(empty.width(), 0.0);
    assert!(empty.height() > 10.0);
    assert!(empty.glyphs().is_empty());
}

#[test]
fn spaces_have_no_glyph_quads() {
    let Some(font) = test_font() else { return };
    let layout = TextLayout::new("a b", &font, 14.0, 1.0);
    assert_eq!(layout.glyphs().len(), 2);
}

#[test]
fn atlas_rasterizes_each_glyph_once() {
    let Some(font) = test_font() else { return };
    let mut atlas = GlyphAtlas::new(256);
    let a = font.fontdue().lookup_glyph_index('a');
    let first = atlas.glyph(&font, a, 20.0).unwrap().unwrap();
    let again = atlas.glyph(&font, a, 20.0).unwrap().unwrap();
    assert_eq!(first, again);
    assert_eq!(atlas.rasterized(), 1);
    assert!(atlas.take_dirty().is_some());
    assert!(atlas.take_dirty().is_none(), "dirty is consumed");

    // Another size is another glyph.
    atlas.glyph(&font, a, 21.0).unwrap();
    assert_eq!(atlas.rasterized(), 2);
}

#[test]
fn full_atlas_reports_and_reset_recovers() {
    let Some(font) = test_font() else { return };
    let mut atlas = GlyphAtlas::new(64);
    let glyphs: Vec<u16> = ('A'..='Z').map(|c| font.fontdue().lookup_glyph_index(c)).collect();
    let full = glyphs.iter().any(|g| atlas.glyph(&font, *g, 24.0).is_err());
    assert!(full, "26 glyphs at 24px cannot fit in 64x64");

    let generation = atlas.generation();
    atlas.reset();
    assert_eq!(atlas.generation(), generation + 1);
    assert!(atlas.glyph(&font, glyphs[0], 24.0).unwrap().is_some());
}

#[test]
fn bad_bytes_are_an_error() {
    assert!(matches!(Font::from_bytes(vec![1, 2, 3]), Err(FontError::Parse(_))));
}
