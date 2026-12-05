use std::cell::RefCell;
use std::fmt;
use std::path::Path;
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};

/// Errors from loading a font.
#[derive(Debug)]
pub enum FontError {
    Io(std::io::Error),
    /// The bytes are not a TrueType/OpenType font.
    Parse(&'static str),
}

impl fmt::Display for FontError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "reading font file: {e}"),
            Self::Parse(e) => write!(f, "parsing font: {e}"),
        }
    }
}

impl std::error::Error for FontError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(e) => Some(e),
            Self::Parse(_) => None,
        }
    }
}

impl From<std::io::Error> for FontError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

/// A loaded font. Cheap to clone: clones share the data.
///
/// Loading only checks the font's table directory. Outlines are read from the
/// font bytes when a glyph is first drawn, and only the glyphs drawn are
/// rasterized (once each, into the glyph atlas). So a font costs its file
/// size plus nothing per glyph it never draws: a large font or a CJK font
/// costs no more memory than a small one until its glyphs are used. With
/// [`Font::from_static`] (`include_bytes!`), the bytes stay in the binary
/// and only the pages actually read are loaded.
#[derive(Clone)]
pub struct Font {
    inner: Rc<FontInner>,
}

enum Data {
    Static(&'static [u8]),
    Owned(Box<[u8]>),
}

impl Data {
    fn bytes(&self) -> &[u8] {
        match self {
            Self::Static(b) => b,
            Self::Owned(b) => b,
        }
    }
}

struct FontInner {
    id: u32,
    data: Data,
    /// Where the font's table directory starts (non-zero in collections).
    offset: u32,
    /// Keys swash's per-font caches.
    key: swash::CacheKey,
}

static NEXT_ID: AtomicU32 = AtomicU32::new(1);

impl Font {
    /// A font from bytes built into the binary: `include_bytes!`. Nothing is
    /// copied.
    pub fn from_static(bytes: &'static [u8]) -> Result<Self, FontError> {
        Self::new(Data::Static(bytes))
    }

    /// A font from bytes in memory. Takes ownership; prefer
    /// [`Font::from_static`] for embedded fonts.
    pub fn from_bytes(bytes: impl Into<Vec<u8>>) -> Result<Self, FontError> {
        Self::new(Data::Owned(bytes.into().into_boxed_slice()))
    }

    /// Reads a font file.
    pub fn from_path(path: impl AsRef<Path>) -> Result<Self, FontError> {
        Self::from_bytes(std::fs::read(path)?)
    }

    fn new(data: Data) -> Result<Self, FontError> {
        let parsed = swash::FontRef::from_index(data.bytes(), 0)
            .ok_or(FontError::Parse("not a TrueType/OpenType font"))?;
        let (offset, key) = (parsed.offset, parsed.key);
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        Ok(Self { inner: Rc::new(FontInner { id, data, offset, key }) })
    }

    /// Unique per loaded font; keys glyph caches.
    pub fn id(&self) -> u32 {
        self.inner.id
    }

    /// The font's glyph for `c`, 0 if it has none.
    pub fn glyph_index(&self, c: char) -> u16 {
        self.swash().charmap().map(c)
    }

    pub(crate) fn swash(&self) -> swash::FontRef<'_> {
        swash::FontRef {
            data: self.inner.data.bytes(),
            offset: self.inner.offset,
            key: self.inner.key,
        }
    }
}

impl PartialEq for Font {
    fn eq(&self, other: &Self) -> bool {
        self.id() == other.id()
    }
}

impl Eq for Font {}

impl fmt::Debug for Font {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let family = self
            .swash()
            .localized_strings()
            .find_by_id(swash::StringId::Family, None)
            .map(|s| s.to_string());
        f.debug_struct("Font").field("id", &self.id()).field("family", &family).finish()
    }
}

thread_local! {
    static DEFAULT_FONT: RefCell<Option<Font>> = const { RefCell::new(None) };
}

/// Font used by text that does not set one. Per thread.
pub fn set_default_font(font: Font) {
    DEFAULT_FONT.with(|f| *f.borrow_mut() = Some(font));
}

/// The font set with [`set_default_font`], if any.
pub fn default_font() -> Option<Font> {
    DEFAULT_FONT.with(|f| f.borrow().clone())
}
