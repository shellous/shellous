//! Scroll boxes, and scrolling them from code.

use shellous_reactive::{Signal, signal};
use shellous_types::Rgba;

use super::element::{Element, Leaf, element};
use super::{BuildCx, View};
use crate::anim::{Look, Transition};
use crate::bind::IntoBind;
use crate::style::{Align, AlignSelf, Corners, Direction, Insets, Length};
use crate::tree::{NodeId, ScrollTo, Tree};

/// A box showing part of `content`, scrolled vertically by the wheel and
/// touchpad (with kinetic scrolling) and by [`Element::scroll_into_view`].
/// Programmatic jumps go through a [`ScrollHandle`]. Changes glide.
///
/// Give it a height (`fill()`, `pct`, pixels): on the axis it scrolls,
/// `content` takes no room, so a long list never makes the box (or its
/// parent) grow. `content` keeps its natural height and is stretched to the
/// box's width. Nested scroll boxes hand the wheel outward once they reach
/// an end.
///
/// ```
/// # use shellous_ui::{column, fill, scroll_y, text};
/// let list = scroll_y(column().gap(4).children((0..100).map(|i| text(format!("item {i}")))))
///     .height(fill());
/// ```
///
/// Scrolling only moves the content's quads: no layout, no reactive work,
/// and content scrolled out of view costs nothing to draw.
pub fn scroll_y(content: impl View) -> Scroll {
    scroll(content, false, true)
}

/// Like [`scroll_y`], sideways. It also takes the vertical wheel.
pub fn scroll_x(content: impl View) -> Scroll {
    scroll(content, true, false)
}

/// Like [`scroll_y`], on both axes.
pub fn scroll_xy(content: impl View) -> Scroll {
    scroll(content, true, true)
}

fn scroll(content: impl View, x: bool, y: bool) -> Scroll {
    let mut inner = element(Direction::ZStack);
    inner.style.align = Align::Stretch;
    inner.leaf = Leaf::Viewport(x, y);
    inner.children.push(Box::new(content));
    Scroll { inner, handle: None }
}

/// A scroll box: see [`scroll_y`]. It has a box's size, padding and paint,
/// and always clips its content.
pub struct Scroll {
    inner: Element,
    handle: Option<ScrollHandle>,
}

/// Forwards box setters to the inner element.
macro_rules! forward {
    ($($(#[$doc:meta])* $name:ident: $ty:ty),* $(,)?) => {$(
        $(#[$doc])*
        pub fn $name<M>(mut self, v: impl IntoBind<$ty, M>) -> Self {
            self.inner = self.inner.$name(v);
            self
        }
    )*};
}

impl Scroll {
    forward! {
        /// Width; see [`Element::width`].
        width: Length,
        /// Height; see [`Element::width`].
        height: Length,
        /// Inner spacing, kept around the content and as the margin when
        /// scrolling into view.
        padding: Insets,
        /// See [`Element::grow`].
        grow: f32,
        /// See [`Element::align_self`].
        align_self: AlignSelf,
        background: Rgba,
        /// See [`Element::radius`].
        radius: Corners,
        border_width: f32,
        border_color: Rgba,
        /// See [`Element::opacity`].
        opacity: f32,
        translate_x: f32,
        translate_y: f32,
    }

    /// Width and height at once.
    pub fn size<MW, MH>(
        self,
        width: impl IntoBind<Length, MW>,
        height: impl IntoBind<Length, MH>,
    ) -> Self {
        self.width(width).height(height)
    }

    /// Border width and color at once.
    pub fn border<MW, MC>(
        self,
        width: impl IntoBind<f32, MW>,
        color: impl IntoBind<Rgba, MC>,
    ) -> Self {
        self.border_width(width).border_color(color)
    }

    /// Lets `handle` scroll this box.
    pub fn handle(mut self, handle: ScrollHandle) -> Self {
        self.handle = Some(handle);
        self
    }

    /// See [`Element::enter`].
    pub fn enter(mut self, look: Look, transition: impl Into<Transition>) -> Self {
        self.inner = self.inner.enter(look, transition);
        self
    }

    /// See [`Element::exit`].
    pub fn exit(mut self, look: Look, transition: impl Into<Transition>) -> Self {
        self.inner = self.inner.exit(look, transition);
        self
    }
}

impl View for Scroll {
    fn build(self, cx: &mut BuildCx) -> NodeId {
        let Self { inner, handle } = self;
        let id = inner.build(cx);
        if let Some(handle) = handle {
            cx.bind_plain(id, handle.request.into_bind(), Tree::scroll_to);
        }
        id
    }
}

/// Scrolls a [`Scroll`] from code, gliding there. Copy it freely; give it
/// to one scroll box with [`Scroll::handle`]. Offsets are logical pixels
/// from the start, kept within range.
///
/// ```
/// # use shellous_ui::{ScrollHandle, column, fill, scroll_y};
/// let top = ScrollHandle::new();
/// let list = scroll_y(column()).height(fill()).handle(top);
/// // Later, from a key or click handler:
/// top.to_y(0.0);
/// ```
#[derive(Clone, Copy)]
pub struct ScrollHandle {
    request: Signal<Option<ScrollTo>>,
}

impl ScrollHandle {
    /// A handle owned by the current reactive owner (like a signal).
    pub fn new() -> Self {
        Self { request: signal(None) }
    }

    /// Scrolls vertically to `y`.
    pub fn to_y(&self, y: f32) {
        self.request.set(Some(ScrollTo::To(None, Some(y))));
    }

    /// Scrolls horizontally to `x`.
    pub fn to_x(&self, x: f32) {
        self.request.set(Some(ScrollTo::To(Some(x), None)));
    }

    /// Scrolls by `dx, dy` from where it is going.
    pub fn by(&self, dx: f32, dy: f32) {
        self.request.set(Some(ScrollTo::By(dx, dy)));
    }
}

impl Default for ScrollHandle {
    fn default() -> Self {
        Self::new()
    }
}
