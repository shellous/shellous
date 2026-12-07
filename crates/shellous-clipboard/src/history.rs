//! The history itself: entries, newest first, within the configured limits.

use std::fmt;
use std::sync::Arc;

use crate::mime;

/// Identifies an entry for as long as it is in the history, also after it
/// moves (copied again). Never reused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct EntryId(pub(crate) u64);

/// What was copied. Cheap to clone, and `Send`: decode an image on a worker
/// thread straight from [`Content::Image`]'s bytes.
#[derive(Clone, PartialEq, Eq)]
pub enum Content {
    /// Text, as UTF-8 (invalid bytes replaced with `U+FFFD`).
    Text(Arc<str>),
    /// An encoded image, as copied: PNG, JPEG or WebP.
    Image { mime: Arc<str>, bytes: Arc<[u8]> },
}

impl Content {
    /// The text, if it is text.
    pub fn text(&self) -> Option<&str> {
        match self {
            Self::Text(text) => Some(text),
            Self::Image { .. } => None,
        }
    }

    /// The encoded image, if it is one.
    pub fn image(&self) -> Option<&Arc<[u8]>> {
        match self {
            Self::Text(_) => None,
            Self::Image { bytes, .. } => Some(bytes),
        }
    }

    /// Its MIME type (`text/plain;charset=utf-8` for text).
    pub fn mime(&self) -> &str {
        match self {
            Self::Text(_) => mime::TEXT[0],
            Self::Image { mime, .. } => mime,
        }
    }

    /// Its size in bytes.
    pub fn len(&self) -> usize {
        match self {
            Self::Text(text) => text.len(),
            Self::Image { bytes, .. } => bytes.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The types to offer it as when it goes back on the clipboard.
    pub(crate) fn offers(&self) -> &[&str] {
        match self {
            Self::Text(_) => &mime::TEXT,
            Self::Image { mime, .. } => match mime::IMAGES.iter().position(|m| m == &&**mime) {
                Some(i) => &mime::IMAGES[i..=i],
                None => &[],
            },
        }
    }

    /// The bytes to write when a client pastes it.
    pub(crate) fn bytes(&self) -> Arc<[u8]> {
        match self {
            Self::Text(text) => Arc::from(text.as_bytes()),
            Self::Image { bytes, .. } => Arc::clone(bytes),
        }
    }
}

impl fmt::Debug for Content {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Text(text) => f.debug_tuple("Text").field(&text.len()).finish(),
            Self::Image { mime, bytes } => {
                f.debug_struct("Image").field("mime", mime).field("len", &bytes.len()).finish()
            }
        }
    }
}

/// One thing that was copied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub(crate) id: EntryId,
    pub(crate) content: Content,
    /// When it was (last) put on the clipboard: orders the history.
    pub(crate) seq: u64,
}

impl Entry {
    pub fn id(&self) -> EntryId {
        self.id
    }

    pub fn content(&self) -> &Content {
        &self.content
    }

    /// The text, if it is text.
    pub fn text(&self) -> Option<&str> {
        self.content.text()
    }
}

/// How much the history keeps.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Limits {
    pub(crate) max_entries: usize,
    pub(crate) max_total_bytes: usize,
}

/// Adds `entry` in its place by `seq`. The same content already in the
/// history moves there instead (keeping its id), so copying something twice
/// leaves one entry. Then drops the oldest entries past `limits`, keeping
/// at least the newest.
pub(crate) fn insert(entries: &mut Vec<Entry>, mut entry: Entry, limits: Limits) {
    if let Some(i) = entries.iter().position(|e| e.content == entry.content) {
        entry.id = entries.remove(i).id;
    }
    let at = entries.iter().position(|e| e.seq < entry.seq).unwrap_or(entries.len());
    entries.insert(at, entry);
    trim(entries, limits);
}

/// Moves entry `id` to the top, as copied at `seq`. False if it is gone.
pub(crate) fn raise(entries: &mut Vec<Entry>, id: EntryId, seq: u64) -> bool {
    let Some(i) = entries.iter().position(|e| e.id == id) else { return false };
    let mut entry = entries.remove(i);
    entry.seq = seq;
    entries.insert(0, entry);
    true
}

fn trim(entries: &mut Vec<Entry>, limits: Limits) {
    entries.truncate(limits.max_entries.max(1));
    let mut total: usize = entries.iter().map(|e| e.content.len()).sum();
    while entries.len() > 1 && total > limits.max_total_bytes {
        total -= entries.pop().map_or(0, |e| e.content.len());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROOMY: Limits = Limits { max_entries: 10, max_total_bytes: 1 << 20 };

    fn text(id: u64, seq: u64, s: &str) -> Entry {
        Entry { id: EntryId(id), content: Content::Text(s.into()), seq }
    }

    fn texts(entries: &[Entry]) -> Vec<&str> {
        entries.iter().map(|e| e.text().unwrap()).collect()
    }

    #[test]
    fn newest_first_even_when_an_older_copy_finishes_reading_last() {
        let mut h = Vec::new();
        insert(&mut h, text(1, 1, "a"), ROOMY);
        insert(&mut h, text(3, 3, "c"), ROOMY);
        // Copied before "c", but its transfer took longer.
        insert(&mut h, text(2, 2, "b"), ROOMY);
        assert_eq!(texts(&h), ["c", "b", "a"]);
    }

    #[test]
    fn copying_the_same_thing_again_moves_it_up_and_keeps_its_id() {
        let mut h = Vec::new();
        insert(&mut h, text(1, 1, "a"), ROOMY);
        insert(&mut h, text(2, 2, "b"), ROOMY);
        insert(&mut h, text(3, 3, "a"), ROOMY);
        assert_eq!(texts(&h), ["a", "b"]);
        assert_eq!(h[0].id, EntryId(1));
    }

    #[test]
    fn the_oldest_go_past_the_entry_and_byte_limits_but_never_the_newest() {
        let mut h = Vec::new();
        let few = Limits { max_entries: 2, max_total_bytes: 1 << 20 };
        for (i, s) in ["a", "b", "c"].into_iter().enumerate() {
            insert(&mut h, text(i as u64, i as u64, s), few);
        }
        assert_eq!(texts(&h), ["c", "b"]);

        let small = Limits { max_entries: 10, max_total_bytes: 5 };
        insert(&mut h, text(9, 9, "dddd"), small);
        assert_eq!(texts(&h), ["dddd", "c"], "4 + 1 bytes fit, 4 + 1 + 1 do not");
        insert(&mut h, text(10, 10, "far too big"), small);
        assert_eq!(texts(&h), ["far too big"], "the newest stays, alone");
    }

    #[test]
    fn raise_moves_an_entry_to_the_top() {
        let mut h = vec![text(2, 2, "b"), text(1, 1, "a")];
        assert!(raise(&mut h, EntryId(1), 5));
        assert_eq!(texts(&h), ["a", "b"]);
        assert_eq!(h[0].seq, 5);
        assert!(!raise(&mut h, EntryId(7), 6));
    }

    #[test]
    fn images_go_back_as_their_own_type_and_text_as_every_text_type() {
        let png = Content::Image { mime: "image/png".into(), bytes: Arc::from(&[1u8, 2][..]) };
        assert_eq!(png.offers(), ["image/png"]);
        assert_eq!(Content::Text("x".into()).offers(), mime::TEXT);
    }
}
