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

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct Insets {
    pub(crate) left: f32,
    pub(crate) right: f32,
    pub(crate) top: f32,
    pub(crate) bottom: f32,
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
    pub(crate) justify: Justify,
    /// Main-axis fill weight for `Fit` sizes, whichever axis the parent lays out on.
    pub(crate) grow: f32,
}
