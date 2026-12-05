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

/// `pct(50)`: half of the parent's content box. Takes any number that
/// converts to `f32`: integers, `f32`, `f64`.
pub fn pct(percent: impl crate::Convert<f32>) -> Length {
    Length::Fraction(percent.convert() / 100.0)
}

/// `fill()`: take all free space (weight 1).
pub fn fill() -> Length {
    Length::Fill(1.0)
}

/// `fit()`: sized to content (the default). Animate it to glide to each
/// new content size: `.width(fit().animate(motion::NORMAL))`.
pub fn fit() -> Length {
    Length::Fit
}

/// Cross-axis alignment of children. In a [`zstack`](crate::zstack), alignment on both axes.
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
/// horizontal and vertical. In a [`zstack`](crate::zstack) both apply; in a row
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

/// How a box places its children.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Direction {
    Row,
    #[default]
    Column,
    /// Children overlap, each placed by `align` on both axes.
    ZStack,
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
    pub const ZERO: Self = Self::all(0.0);

    /// Same order as the `(left, top, right, bottom)` tuple.
    pub const fn new(left: f32, top: f32, right: f32, bottom: f32) -> Self {
        Self { left, right, top, bottom }
    }

    pub const fn all(v: f32) -> Self {
        Self::new(v, v, v, v)
    }

    /// `x` left and right, `y` top and bottom; same as the `(x, y)` tuple.
    pub const fn symmetric(x: f32, y: f32) -> Self {
        Self::new(x, y, x, y)
    }

    /// Left and right only.
    pub const fn x(v: f32) -> Self {
        Self::symmetric(v, 0.0)
    }

    /// Top and bottom only.
    pub const fn y(v: f32) -> Self {
        Self::symmetric(0.0, v)
    }

    pub const fn left(v: f32) -> Self {
        Self::new(v, 0.0, 0.0, 0.0)
    }

    pub const fn top(v: f32) -> Self {
        Self::new(0.0, v, 0.0, 0.0)
    }

    pub const fn right(v: f32) -> Self {
        Self::new(0.0, 0.0, v, 0.0)
    }

    pub const fn bottom(v: f32) -> Self {
        Self::new(0.0, 0.0, 0.0, v)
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

    /// Same order as the tuple form: clockwise from the top left.
    pub const fn new(top_left: f32, top_right: f32, bottom_right: f32, bottom_left: f32) -> Self {
        Self { top_left, top_right, bottom_right, bottom_left }
    }

    pub const fn all(r: f32) -> Self {
        Self::new(r, r, r, r)
    }

    /// Rounds only the top-left corner.
    pub const fn top_left(r: f32) -> Self {
        Self::new(r, 0.0, 0.0, 0.0)
    }

    /// Rounds only the top-right corner.
    pub const fn top_right(r: f32) -> Self {
        Self::new(0.0, r, 0.0, 0.0)
    }

    /// Rounds only the bottom-right corner.
    pub const fn bottom_right(r: f32) -> Self {
        Self::new(0.0, 0.0, r, 0.0)
    }

    /// Rounds only the bottom-left corner.
    pub const fn bottom_left(r: f32) -> Self {
        Self::new(0.0, 0.0, 0.0, r)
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
