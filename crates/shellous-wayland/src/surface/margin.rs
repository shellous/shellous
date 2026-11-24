/// Margins applied outside an anchored layer surface.
///
/// Positive values move the surface inward from the anchor edge.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Margin {
    pub(crate) top: i32,
    pub(crate) right: i32,
    pub(crate) bottom: i32,
    pub(crate) left: i32,
}

impl Margin {
    pub fn new(top: i32, right: i32, bottom: i32, left: i32) -> Self {
        Self { top, right, bottom, left }
    }

    /// The same margin on all four sides.
    pub fn uniform(value: i32) -> Self {
        Self::new(value, value, value, value)
    }
}
