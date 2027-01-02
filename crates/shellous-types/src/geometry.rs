/// Width and height in pixels. Logical or buffer pixels depending on context.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Size {
    pub width: u32,
    pub height: u32,
}

impl Size {
    pub const ZERO: Self = Self::new(0, 0);

    pub const fn new(width: u32, height: u32) -> Self {
        Self { width, height }
    }

    /// True if either side is zero.
    pub const fn is_empty(self) -> bool {
        self.width == 0 || self.height == 0
    }
}

/// Axis-aligned rectangle in surface-local pixels, origin top-left.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, width: u32, height: u32) -> Self {
        Self { x, y, width, height }
    }

    /// A rect at the origin covering `size`.
    pub const fn from_size(size: Size) -> Self {
        Self::new(0, 0, size.width, size.height)
    }

    /// True if either side is zero.
    pub const fn is_empty(self) -> bool {
        self.width == 0 || self.height == 0
    }

    /// The right edge, exclusive. `i64` so `x + width` cannot overflow.
    pub const fn right(self) -> i64 {
        self.x as i64 + self.width as i64
    }

    /// The bottom edge, exclusive. `i64` so `y + height` cannot overflow.
    pub const fn bottom(self) -> i64 {
        self.y as i64 + self.height as i64
    }

    /// Whether `other` lies entirely inside `self` (edges may touch).
    pub const fn contains(self, other: Rect) -> bool {
        self.x <= other.x
            && self.y <= other.y
            && self.right() >= other.right()
            && self.bottom() >= other.bottom()
    }

    /// The smallest rect holding both.
    pub fn union(self, other: Rect) -> Rect {
        let (x0, y0) = (self.x.min(other.x), self.y.min(other.y));
        let (x1, y1) = (self.right().max(other.right()), self.bottom().max(other.bottom()));
        Self::from_edges(x0, y0, x1, y1)
    }

    /// The part of `self` inside `other`; `None` if they do not overlap.
    pub fn intersect(self, other: Rect) -> Option<Rect> {
        let (x0, y0) = (self.x.max(other.x), self.y.max(other.y));
        let (x1, y1) = (self.right().min(other.right()), self.bottom().min(other.bottom()));
        let r = Self::from_edges(x0, y0, x1, y1);
        (!r.is_empty()).then_some(r)
    }

    /// From its edges; a side with `x1 <= x0` (or `y1 <= y0`) is zero.
    fn from_edges(x0: i32, y0: i32, x1: i64, y1: i64) -> Rect {
        let side = |lo: i32, hi: i64| u32::try_from(hi - i64::from(lo)).unwrap_or(0);
        Self::new(x0, y0, side(x0, x1), side(y0, y1))
    }
}

#[cfg(test)]
mod tests {
    use super::Rect;

    #[test]
    fn union_covers_both_without_overflow() {
        let a = Rect::new(0, 0, 10, 10);
        let b = Rect::new(20, 5, 5, 20);
        assert_eq!(a.union(b), Rect::new(0, 0, 25, 25));
        // `x + width` past `i32::MAX`: fine, edges are `i64`.
        let far = Rect::new(i32::MAX - 10, 0, 20, 1);
        assert_eq!(Rect::new(0, 0, 1, 1).union(far).width, i32::MAX as u32 + 10);
    }

    #[test]
    fn intersect_and_contains() {
        let a = Rect::new(0, 0, 10, 10);
        assert_eq!(a.intersect(Rect::new(5, -5, 10, 10)), Some(Rect::new(5, 0, 5, 5)));
        assert_eq!(a.intersect(Rect::new(10, 0, 5, 5)), None);
        assert!(a.contains(Rect::new(2, 2, 8, 8)));
        assert!(a.contains(a));
        assert!(!a.contains(Rect::new(2, 2, 9, 8)));
    }
}

/// A corner of a rectangle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Corner {
    TopLeft,
    TopRight,
    BottomRight,
    BottomLeft,
}
