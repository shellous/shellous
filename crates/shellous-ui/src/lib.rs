//! Retained, reactive UI for shellous surfaces.
//!
//! Describe the UI once with builders ([`row`], [`column`], [`stack`],
//! [`rect`], [`spacer`], [`text`]); every prop takes a plain value, a
//! signal, a memo or a closure. Mounting builds a node tree and binds each
//! reactive prop with one effect, so a signal change updates exactly the
//! props that read it.
//!
//! Layout is a small flexbox-like engine: rows, columns and stacks with
//! fixed, fill, fraction and fit-to-content sizes, padding, gap, align and
//! justify. Sizes are cached per node; a change re-measures only the node
//! and its ancestors.
//!
//! Each prop belongs to a cost class, cheapest first:
//! - transform (`opacity`, `translate_*`): display list only;
//! - paint (`background`, `radius`, `border_*`, text `color`): display list only;
//! - layout (`width`, `padding`, `gap`, text content/size, ...): re-measure
//!   along the path to the root, then the display list.
//!
//! Prefer transforms for animation. Damage is computed per node, so the
//! compositor only recomposites what changed.

mod layout;
mod style;
mod tree;
mod ui;
mod value;
mod view;

pub use shellous_text::{Font, FontError, set_default_font};
pub use style::{Align, Justify, Length, fill, pct};
pub use tree::{Damage, NodeId, UiStats};
pub use ui::Ui;
pub use value::{Convert, IntoValue};
#[doc(hidden)]
pub use value::{FromFn, FromReactive, Static};
pub use view::{BuildCx, Element, View, column, rect, row, spacer, stack, text};

#[cfg(test)]
mod tests;
