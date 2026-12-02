//! Style value types. All lengths are logical pixels.

/// A node's size along one axis.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum Length {
    /// Sized to content (the default).
    #[default]
    Fit,
    /// Logical pixels.
    Px(f32),
    /// Share of the parent's free main-axis space, by weight. On the cross
    /// axis, fills the parent.
    Fill(f32),
    /// Fraction of the parent's content box, `0.0..=1.0`.
    Fraction(f32),
}

/// `pct(50.0)`: half of the parent's content box.
pub fn pct(percent: f32) -> Length {
    Length::Fraction(percent / 100.0)
}

/// `fill()`: take all free space (weight 1).
pub fn fill() -> Length {
    Length::Fill(1.0)
}

/// Cross-axis alignment of children. In a stack, alignment on both axes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Align {
    Start,
    Center,
    End,
    /// Children sized to content fill the cross axis (the default).
    #[default]
    Stretch,
}

/// Where one child sits in its parent, overriding the parent's `align`:
/// horizontal and vertical. In a [`stack`](crate::stack) both apply; in a row
/// only `y` (the cross axis), in a column only `x`. Setters take an [`Align`]
/// (both axes) or `(x, y)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AlignSelf {
    pub x: Align,
    pub y: Align,
}

/// Main-axis distribution of children.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Justify {
    #[default]
    Start,
    Center,
    End,
    SpaceBetween,
    SpaceAround,
    SpaceEvenly,
}

/// How a container places its children.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Direction {
    Row,
    #[default]
    Column,
    /// Children overlap, each placed by `align` on both axes.
    Stack,
}

/// Space inside a box's edges, logical pixels. Setters also take a number
/// (all sides), `(x, y)` or `(left, top, right, bottom)`.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Insets {
    pub left: f32,
    pub right: f32,
    pub top: f32,
    pub bottom: f32,
}

impl Insets {
    pub const fn all(v: f32) -> Self {
        Self { left: v, right: v, top: v, bottom: v }
    }

    pub const fn symmetric(x: f32, y: f32) -> Self {
        Self { left: x, right: x, top: y, bottom: y }
    }
}

/// Layout props of one node.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct LayoutStyle {
    pub(crate) direction: Direction,
    pub(crate) width: Length,
    pub(crate) height: Length,
    pub(crate) padding: Insets,
    pub(crate) gap: f32,
    pub(crate) align: Align,
    /// Overrides the parent's `align` for this node.
    pub(crate) align_self: Option<AlignSelf>,
    pub(crate) justify: Justify,
    /// Main-axis fill weight for `Fit` sizes, whichever axis the parent lays out on.
    pub(crate) grow: f32,
}

/// Corner radii, logical pixels. Setters also take a number (all corners)
/// or `(top_left, top_right, bottom_right, bottom_left)`.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Corners {
    pub top_left: f32,
    pub top_right: f32,
    pub bottom_right: f32,
    pub bottom_left: f32,
}

impl Corners {
    pub const ZERO: Self = Self::all(0.0);

    pub const fn all(r: f32) -> Self {
        Self { top_left: r, top_right: r, bottom_right: r, bottom_left: r }
    }

    /// Rounds the two top corners; the bottom ones stay square.
    pub const fn top(r: f32) -> Self {
        Self { top_left: r, top_right: r, bottom_right: 0.0, bottom_left: 0.0 }
    }

    /// Rounds the two bottom corners.
    pub const fn bottom(r: f32) -> Self {
        Self { top_left: 0.0, top_right: 0.0, bottom_right: r, bottom_left: r }
    }

    /// Rounds the two left corners.
    pub const fn left(r: f32) -> Self {
        Self { top_left: r, top_right: 0.0, bottom_right: 0.0, bottom_left: r }
    }

    /// Rounds the two right corners.
    pub const fn right(r: f32) -> Self {
        Self { top_left: 0.0, top_right: r, bottom_right: r, bottom_left: 0.0 }
    }

    /// Top-left, top-right, bottom-right, bottom-left.
    pub const fn to_array(self) -> [f32; 4] {
        [self.top_left, self.top_right, self.bottom_right, self.bottom_left]
    }

    pub const fn from_array([top_left, top_right, bottom_right, bottom_left]: [f32; 4]) -> Self {
        Self { top_left, top_right, bottom_right, bottom_left }
    }

    /// Every radius is zero: square corners.
    pub fn is_square(self) -> bool {
        self.to_array().iter().all(|&r| r <= 0.0)
    }

    pub(crate) fn map(self, f: impl Fn(f32) -> f32) -> Self {
        Self::from_array(self.to_array().map(f))
    }
}
