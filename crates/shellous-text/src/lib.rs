//! Text for shellous: fonts you load, line layout and a glyph atlas, on top
//! of `fontdue`.
//!
//! There is no system font lookup: load font files or bytes with
//! [`Font::from_path`] / [`Font::from_bytes`], optionally make one the
//! default with [`set_default_font`].

mod atlas;
mod font;
mod layout;

pub use atlas::{ATLAS_SIZE, AtlasEntry, AtlasFull, GlyphAtlas, with_atlas};
pub use font::{Font, FontError, default_font, set_default_font};
pub use layout::{PlacedGlyph, TextLayout};

#[cfg(test)]
mod tests;
