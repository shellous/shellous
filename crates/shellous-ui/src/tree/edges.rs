//! [`Edges`]: a float rectangle given by its four edges.

use shellous_types::{Rect, Size};

use crate::layout::Bounds;

/// A rectangle by its edges: `x0, y0` top-left, `x1, y1` bottom-right
/// (exclusive). Empty when `x1 <= x0` or `y1 <= y0`; intersecting keeps
/// such a result instead of clamping it, so an empty clip stays empty.
///
/// Layout works in [`Bounds`] (origin and size, logical pixels); painting,
/// clipping and damage work in `Edges`, mostly in buffer pixels. Each field
/// of this type says which.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(super) struct Edges {
    pub(super) x0: f32,
    pub(super) y0: f32,
    pub(super) x1: f32,
    pub(super) y1: f32,
}

impl Edges {
    pub(super) const fn new(x0: f32, y0: f32, x1: f32, y1: f32) -> Self {
        Self { x0, y0, x1, y1 }
    }

    /// `[x, y, w, h]`, as [`Quad::rect`](shellous_gfx::Quad) holds it.
    pub(super) fn from_rect([x, y, w, h]: [f32; 4]) -> Self {
        Self::new(x, y, x + w, y + h)
    }

    /// `[x0, y0, x1, y1]`, as [`Quad::clip`](shellous_gfx::Quad) holds it.
    pub(super) const fn from_array([x0, y0, x1, y1]: [f32; 4]) -> Self {
        Self::new(x0, y0, x1, y1)
    }

    pub(super) const fn to_array(self) -> [f32; 4] {
        [self.x0, self.y0, self.x1, self.y1]
    }

    /// `0, 0` to `size`.
    pub(super) fn of_size(size: Size) -> Self {
        Self::new(0.0, 0.0, size.width as f32, size.height as f32)
    }

    pub(super) fn width(self) -> f32 {
        self.x1 - self.x0
    }

    pub(super) fn height(self) -> f32 {
        self.y1 - self.y0
    }

    pub(super) fn is_empty(self) -> bool {
        self.x1 <= self.x0 || self.y1 <= self.y0
    }

    /// Every edge multiplied by `scale` (logical to buffer pixels).
    pub(super) fn scaled(self, scale: f32) -> Self {
        Self::new(self.x0 * scale, self.y0 * scale, self.x1 * scale, self.y1 * scale)
    }

    /// Every edge rounded to the nearest whole pixel.
    pub(super) fn rounded(self) -> Self {
        Self::new(self.x0.round(), self.y0.round(), self.x1.round(), self.y1.round())
    }

    /// Grown by `by` on every side.
    pub(super) fn grown(self, by: f32) -> Self {
        Self::new(self.x0 - by, self.y0 - by, self.x1 + by, self.y1 + by)
    }

    /// The part inside both; may be empty (see [`Edges`]).
    pub(super) fn intersect(self, other: Self) -> Self {
        Self::new(
            self.x0.max(other.x0),
            self.y0.max(other.y0),
            self.x1.min(other.x1),
            self.y1.min(other.y1),
        )
    }

    /// The smallest rectangle holding both.
    pub(super) fn union(self, other: Self) -> Self {
        Self::new(
            self.x0.min(other.x0),
            self.y0.min(other.y0),
            self.x1.max(other.x1),
            self.y1.max(other.y1),
        )
    }

    /// Whether the two share any area (touching edges do not count).
    pub(super) fn overlaps(self, other: Self) -> bool {
        self.x0 < other.x1 && self.x1 > other.x0 && self.y0 < other.y1 && self.y1 > other.y0
    }

    /// The smallest whole-pixel [`Rect`] covering it (edges floored and
    /// ceiled); `None` if that is empty.
    pub(super) fn round_out(self) -> Option<Rect> {
        let (x0, y0) = (self.x0.floor() as i32, self.y0.floor() as i32);
        let (x1, y1) = (self.x1.ceil() as i32, self.y1.ceil() as i32);
        (x1 > x0 && y1 > y0).then(|| Rect::new(x0, y0, (x1 - x0) as u32, (y1 - y0) as u32))
    }
}

impl From<Bounds> for Edges {
    fn from(b: Bounds) -> Self {
        Self::new(b.x, b.y, b.x + b.w, b.y + b.h)
    }
}
