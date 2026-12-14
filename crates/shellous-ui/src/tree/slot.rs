//! The animatable props.

use shellous_types::Rgba;

use super::{Axis, Content, Node, NodeId, Text, Tree, Viewport};
use crate::anim::Interpolate;
use crate::style::{Corners, Length};

/// One animatable prop: how to read it from a node and write it back.
/// Each prop is a zero-sized type, so an animation stores a plain function
/// pointer for it (see `apply`) and needs no runtime dispatch.
pub(crate) trait Slot: 'static {
    type T: Interpolate;
    /// Identifies the prop among a node's running animations.
    const KEY: u8;
    /// Distance from the target that counts as arrived.
    const EPSILON: f32;
    fn get(node: &Node) -> Option<Self::T>;
    fn set(tree: &mut Tree, id: NodeId, value: Self::T) -> bool;
}

/// A tenth of a logical pixel: invisible even at 2x scale.
const PX: f32 = 0.1;
/// About one step of an 8-bit channel.
const UNIT: f32 = 1.0 / 512.0;

/// Declares a [`Slot`]: `$name`, key, epsilon, type, how to read it from a
/// node, and how to write it into the tree.
macro_rules! slot {
    (
        $name:ident, $key:expr, $eps:expr, $ty:ty,
        |$node:ident| $get:expr,
        |$tree:ident, $id:ident, $v:ident| $set:expr
    ) => {
        pub(crate) struct $name;

        impl Slot for $name {
            type T = $ty;
            const KEY: u8 = $key;
            const EPSILON: f32 = $eps;

            fn get($node: &Node) -> Option<$ty> {
                $get
            }

            fn set($tree: &mut Tree, $id: NodeId, $v: $ty) -> bool {
                $set
            }
        }
    };
}

/// A paint prop: changing it repaints, never relayouts.
macro_rules! paint_slot {
    ($name:ident, $key:expr, $eps:expr, $ty:ty, |$node:ident| $get:expr, |$p:ident, $v:ident| $set:expr) => {
        slot!($name, $key, $eps, $ty, |$node| $get, |tree, id, $v| tree
            .update_paint(id, |$p| $set));
    };
}

/// A layout prop: changing it re-measures the node and its ancestors.
macro_rules! layout_slot {
    ($name:ident, $key:expr, $ty:ty, |$node:ident| $get:expr, |$s:ident, $v:ident| $set:expr) => {
        slot!($name, $key, PX, $ty, |$node| $get, |tree, id, $v| tree.update_layout(id, |$s| $set));
    };
}

/// A viewport's prop; `None` on other nodes.
fn viewport<T>(node: &Node, get: impl FnOnce(&Viewport) -> T) -> Option<T> {
    match &node.content {
        Content::Viewport(v) => Some(get(v)),
        _ => None,
    }
}

/// A text node's prop; `None` on other nodes.
fn text<T>(node: &Node, get: impl FnOnce(&Text) -> T) -> Option<T> {
    match &node.content {
        Content::Text(t) => Some(get(t)),
        _ => None,
    }
}

// Paint.
paint_slot!(Opacity, 0, UNIT, f32, |n| Some(n.paint.opacity), |p, v| p.opacity = v.clamp(0.0, 1.0));
paint_slot!(TranslateX, 1, PX, f32, |n| Some(n.paint.translate.0), |p, v| p.translate.0 = v);
paint_slot!(TranslateY, 2, PX, f32, |n| Some(n.paint.translate.1), |p, v| p.translate.1 = v);
paint_slot!(Radius, 3, PX, Corners, |n| Some(n.paint.radius), |p, v| p.radius =
    v.map(|r| r.max(0.0)));
paint_slot!(BorderWidth, 4, PX, f32, |n| Some(n.paint.border_width), |p, v| p.border_width =
    v.max(0.0));
paint_slot!(Background, 5, UNIT, Rgba, |n| n.paint.background, |p, v| p.background = Some(v));
paint_slot!(BorderColor, 6, UNIT, Rgba, |n| Some(n.paint.border_color), |p, v| p.border_color = v);
// A viewport's shown offset: moves its child, never relayouts.
slot!(ScrollX, 7, PX, f32, |n| viewport(n, |v| v.shown.0), |tree, id, v| tree.set_scroll_shown(
    id,
    Axis::X,
    v
));
slot!(ScrollY, 8, PX, f32, |n| viewport(n, |v| v.shown.1), |tree, id, v| tree.set_scroll_shown(
    id,
    Axis::Y,
    v
));

// Text. A color change repaints; a size change relayouts.
slot!(TextColor, 9, UNIT, Rgba, |n| text(n, |t| t.color), |tree, id, v| tree.set_text_color(id, v));
slot!(FontSize, 10, PX, f32, |n| text(n, |t| t.size), |tree, id, v| tree
    .set_font_size(id, v.max(1.0)));

// Layout.
layout_slot!(Width, 11, Length, |n| Some(n.style.width), |s, v| s.width = v);
layout_slot!(Height, 12, Length, |n| Some(n.style.height), |s, v| s.height = v);
layout_slot!(Gap, 13, f32, |n| Some(n.style.gap), |s, v| s.gap = v.max(0.0));
layout_slot!(Grow, 14, f32, |n| Some(n.style.grow), |s, v| s.grow = v.max(0.0));
// The size laid out with on a `Fit` axis, while it glides to new content.
slot!(ShownWidth, 15, PX, f32, |n| n.fit_glide[0].and_then(|g| g.shown), |tree, id, v| tree
    .set_shown(id, 0, v));
slot!(ShownHeight, 16, PX, f32, |n| n.fit_glide[1].and_then(|g| g.shown), |tree, id, v| tree
    .set_shown(id, 1, v));
