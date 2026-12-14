//! How a node looks as it arrives or leaves.

use shellous_types::Rgba;

use super::running::Apply;
use super::{Interpolate, Vec4};
use crate::bind::Convert;
use crate::style::Corners;
use crate::tree::{Node, Slot, apply, slot};

/// How a node looks as it arrives or leaves: a few paint props, each at the
/// value to start from ([`Element::enter`](crate::Element::enter)) or to end
/// at ([`Element::exit`](crate::Element::exit)). Props it does not name keep
/// their own value. Made with [`look`].
///
/// ```
/// # use shellous_ui::{look, motion, text};
/// // Fades and slides in from 8 px to the right; fades out in place.
/// let label = text("saved")
///     .enter(look().opacity(0.0).translate_x(8.0), motion::NORMAL)
///     .exit(look().opacity(0.0), motion::FAST);
/// ```
///
/// Only paint props: arriving and leaving never move other nodes.
#[derive(Clone, Default)]
pub struct Look {
    pub(crate) poses: Vec<Pose>,
}

/// One prop of a [`Look`].
#[derive(Clone, Copy)]
pub(crate) struct Pose {
    pub(crate) key: u8,
    pub(crate) epsilon: f32,
    pub(crate) apply: Apply,
    /// The node's own value of this prop, as numbers; `None` if it has none
    /// (no background, not a text): the pose is skipped.
    pub(crate) current: fn(&Node) -> Option<Vec4>,
    pub(crate) value: Vec4,
}

/// An empty [`Look`], to add props to.
pub fn look() -> Look {
    Look::default()
}

impl Look {
    pub fn opacity(self, v: impl Convert<f32>) -> Self {
        self.with::<slot::Opacity>(v.convert())
    }

    /// Offset, logical pixels.
    pub fn translate_x(self, v: impl Convert<f32>) -> Self {
        self.with::<slot::TranslateX>(v.convert())
    }

    /// Offset, logical pixels.
    pub fn translate_y(self, v: impl Convert<f32>) -> Self {
        self.with::<slot::TranslateY>(v.convert())
    }

    pub fn background(self, v: Rgba) -> Self {
        self.with::<slot::Background>(v)
    }

    pub fn radius(self, v: impl Convert<Corners>) -> Self {
        self.with::<slot::Radius>(v.convert())
    }

    pub fn border_width(self, v: impl Convert<f32>) -> Self {
        self.with::<slot::BorderWidth>(v.convert())
    }

    pub fn border_color(self, v: Rgba) -> Self {
        self.with::<slot::BorderColor>(v)
    }

    /// Text color.
    pub fn color(self, v: Rgba) -> Self {
        self.with::<slot::TextColor>(v)
    }

    /// Sets the prop of slot `S`, replacing an earlier value for it.
    fn with<S: Slot>(mut self, v: S::T) -> Self {
        let Some(value) = v.to_vec4() else { return self };
        self.poses.retain(|p| p.key != S::KEY);
        self.poses.push(Pose {
            key: S::KEY,
            epsilon: S::EPSILON,
            apply: apply::<S>,
            current: current::<S>,
            value,
        });
        self
    }
}

fn current<S: Slot>(node: &Node) -> Option<Vec4> {
    S::get(node)?.to_vec4()
}
