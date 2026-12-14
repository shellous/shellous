//! Values that can animate, as up to four numbers.

use shellous_types::Rgba;

use crate::style::{Corners, Length};

pub(crate) type Vec4 = [f32; 4];

/// Values that can be animated: numbers, colors, pixel lengths.
pub trait Interpolate: Copy + PartialEq + 'static {
    /// As numbers to interpolate; `None` if this value cannot animate
    /// (e.g. a `Fit` length), in which case changes apply instantly.
    fn to_vec4(self) -> Option<Vec4>;
    fn from_vec4(v: Vec4) -> Self;
    /// Where to start when the prop had no value yet. Colors fade in from
    /// transparent; other types jump.
    fn fade_from(_target: Self) -> Option<Self> {
        None
    }
}

impl Interpolate for f32 {
    fn to_vec4(self) -> Option<Vec4> {
        Some([self, 0.0, 0.0, 0.0])
    }

    fn from_vec4(v: Vec4) -> Self {
        v[0]
    }
}

impl Interpolate for Rgba {
    fn to_vec4(self) -> Option<Vec4> {
        Some([self.r, self.g, self.b, self.a])
    }

    fn from_vec4(v: Vec4) -> Self {
        Rgba::new(v[0], v[1], v[2], v[3].clamp(0.0, 1.0))
    }

    fn fade_from(target: Self) -> Option<Self> {
        Some(Rgba { a: 0.0, ..target })
    }
}

impl Interpolate for Corners {
    fn to_vec4(self) -> Option<Vec4> {
        Some(self.to_array())
    }

    fn from_vec4(v: Vec4) -> Self {
        Corners::from_array(v.map(|r| r.max(0.0)))
    }
}

impl Interpolate for Length {
    fn to_vec4(self) -> Option<Vec4> {
        match self {
            Length::Px(v) => Some([v, 0.0, 0.0, 0.0]),
            _ => None,
        }
    }

    fn from_vec4(v: Vec4) -> Self {
        Length::Px(v[0].max(0.0))
    }
}
