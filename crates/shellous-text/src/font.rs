use std::cell::RefCell;
use std::fmt;
use std::path::Path;
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};

/// Errors from loading a font.
#[derive(Debug)]
pub enum FontError {
    Io(std::io::Error),
    /// The bytes are not a font fontdue can read.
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

/// A loaded font. Cheap to clone: clones share the parsed data.
#[derive(Clone)]
pub struct Font {
    inner: Rc<FontInner>,
}

struct FontInner {
    id: u32,
    font: fontdue::Font,
}

static NEXT_ID: AtomicU32 = AtomicU32::new(1);

impl Font {
    /// Parses a TrueType/OpenType font from memory, e.g. `include_bytes!`.
    pub fn from_bytes(bytes: impl Into<Vec<u8>>) -> Result<Self, FontError> {
        let bytes: Vec<u8> = bytes.into();
        let settings = fontdue::FontSettings { scale: 40.0, ..fontdue::FontSettings::default() };
        let font = fontdue::Font::from_bytes(bytes, settings).map_err(FontError::Parse)?;
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        Ok(Self { inner: Rc::new(FontInner { id, font }) })
    }

    /// Reads and parses a font file.
    pub fn from_path(path: impl AsRef<Path>) -> Result<Self, FontError> {
        Self::from_bytes(std::fs::read(path)?)
    }

    /// Unique per loaded font; keys glyph caches.
    pub fn id(&self) -> u32 {
        self.inner.id
    }

    pub(crate) fn fontdue(&self) -> &fontdue::Font {
        &self.inner.font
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
        f.debug_struct("Font").field("id", &self.id()).field("name", &self.inner.font.name()).finish()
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
