//! Retained, reactive UI for shellous surfaces.
//!
//! Three layers:
//! - **views** describe the UI with builders ([`row`], [`column`],
//!   [`zstack`], [`rect`], [`fillet`], [`spacer`], [`text`], [`image`], [`scroll_y`], and the dynamic
//!   [`show`], [`either`], [`each`]). They run once and are consumed;
//! - **nodes** are the retained tree the views build. Props are stored as
//!   plain values and updated in place;
//! - **primitives** are the quads a frame draws, kept between frames and
//!   patched per node.
//!
//! Every prop setter takes a plain value, a signal or memo, or a closure,
//! and each costs what it needs: a plain value is written once, a signal or
//! memo gets one fixed subscription, a closure one effect. Numbers, colors
//! and pixel sizes can be [`animated`]: the value itself says how it moves
//! (`(move || ...).spring()`), and the in-between frames never touch the
//! reactive graph.
//!
//! Each change costs according to what it touches, cheapest first:
//! - transform (`opacity`, `translate_*`) and paint (`background`,
//!   `radius`, `border_*`, text `color`): that node's quads, in place;
//! - layout (`width`, `padding`, `gap`, text content/size, structure):
//!   re-measure along the path to the root, then rebuild the display list.
//!
//! Layout is a small flexbox-like engine: rows, columns and z-stacks (overlapping children) with
//! fixed, fill, fraction and fit-to-content sizes, padding, gap, align and
//! justify. Damage is computed per node, so the compositor only
//! recomposites what changed.

mod anim;
mod bind;
mod layout;
mod style;
mod tree;
mod ui;
mod view;

pub use anim::{
    Animate, Animated, Easing, Interpolate, Look, Spring, Transition, animated, look, motion,
};
pub use bind::{Bind, Convert, IntoBind};
#[doc(hidden)]
pub use bind::{FromAnimated, FromFn, FromSignal, Static};
pub use shellous_image::{Fit, Image, ImageError};
pub use shellous_text::{Font, FontError, set_default_font};
pub use shellous_types::{Corner, CursorShape, KeyEvent, KeyState, Keysym, Modifiers};
pub use style::{Align, AlignSelf, Corners, Insets, Justify, Length, fill, fit, pct};
pub use tree::{
    ClickEvent, Damage, DragEvent, MouseButton, NodeId, PointerEvent, PointerMove, PressEvent,
    ScrollEvent, UiStats, Visible,
};
pub use ui::Ui;
pub use view::{
    BuildCx, Dynamic, Element, Scroll, ScrollHandle, View, column, each, either, fillet, image,
    keyed, rect, row, scroll_x, scroll_xy, scroll_y, show, spacer, text, zstack,
};

#[cfg(test)]
mod tests;
