//! Text for shellous: fonts you load, shaped line layout and a glyph atlas,
//! on top of `swash`. Fonts are parsed lazily: a glyph's outline is read
//! only when it is first drawn.
//!
//! There is no system font lookup: load font files or bytes with
//! [`Font::from_static`] (`include_bytes!`), [`Font::from_path`] or
//! [`Font::from_bytes`], and optionally make one the
//! default with [`set_default_font`].

mod atlas;
mod font;
mod layout;

pub use atlas::{ATLAS_SIZE, AtlasEntry, AtlasFull, GlyphAtlas, with_atlas};
pub use font::{Font, FontError, default_font, set_default_font};
pub use layout::{PlacedGlyph, TextLayout};

#[cfg(test)]
mod tests;
