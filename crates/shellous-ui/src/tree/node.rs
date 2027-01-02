//! What a node is: its props, content, handlers and paint state.

use std::rc::Rc;

use shellous_image::{Fit, Image};
use shellous_text::{Font, TextLayout};
use shellous_types::{Corner, CursorShape, KeyEvent, Rgba, Size};
use slotmap::new_key_type;

use super::Viewport;
use super::edges::Edges;
use crate::anim::{Look, Transition};
use crate::layout::Bounds;
use crate::style::{Corners, LayoutStyle};

new_key_type! {
    /// A node in a [`Ui`](crate::Ui) tree. Stable for the node's lifetime.
    pub struct NodeId;
}

/// Paint and transform props. Changing these never triggers layout.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Paint {
    pub(crate) background: Option<Rgba>,
    pub(crate) radius: Corners,
    /// Paints a concave corner piece instead of a box.
    pub(crate) fillet: Option<Corner>,
    pub(crate) border_width: f32,
    pub(crate) border_color: Rgba,
    /// Multiplies this node and its children.
    pub(crate) opacity: f32,
    /// Offset applied to this node and its children after layout.
    pub(crate) translate: (f32, f32),
    /// Children are drawn only inside this node's box.
    pub(crate) clip: bool,
}

impl Default for Paint {
    fn default() -> Self {
        Self {
            background: None,
            radius: Corners::ZERO,
            fillet: None,
            border_width: 0.0,
            border_color: Rgba::TRANSPARENT,
            opacity: 1.0,
            translate: (0.0, 0.0),
            clip: false,
        }
    }
}

/// A text leaf's props and its cached layout.
#[derive(Debug, Clone)]
pub(crate) struct Text {
    pub(crate) content: String,
    /// `None`: the thread's default font.
    pub(crate) font: Option<Font>,
    /// Logical pixels.
    pub(crate) size: f32,
    pub(crate) color: Rgba,
    /// Rebuilt when content, font, size or scale change.
    pub(super) layout: Option<TextLayout>,
}

impl Default for Text {
    fn default() -> Self {
        Self { content: String::new(), font: None, size: 14.0, color: Rgba::WHITE, layout: None }
    }
}

/// An image leaf's props.
#[derive(Debug, Clone, Default)]
pub(crate) struct ImageContent {
    /// `None`: draws nothing (yet), and measures as an empty box.
    pub(crate) image: Option<Image>,
    pub(crate) fit: Fit,
}

pub(crate) enum Content {
    Box,
    Text(Text),
    Image(ImageContent),
    /// No box of its own: layout and painting treat its children as
    /// children of its parent. Holds the dynamic part of `show`/`each`.
    Fragment,
    /// A box showing part of its child, which it scrolls and clips. Built
    /// by [`scroll_y`](crate::scroll_y) and friends.
    Viewport(Viewport),
}

pub(crate) type ClickHandler = Rc<dyn Fn(&ClickEvent) -> bool>;
pub(crate) type PressHandler = Rc<dyn Fn(&PressEvent) -> bool>;
pub(crate) type ReleaseHandler = Rc<dyn Fn(&PressEvent)>;
pub(crate) type DragHandler = Rc<dyn Fn(&DragEvent)>;
pub(crate) type MoveHandler = Rc<dyn Fn(&PointerMove)>;
pub(crate) type HoverHandler = Rc<dyn Fn(bool)>;
pub(crate) type KeyHandler = Rc<dyn Fn(&KeyEvent) -> bool>;
pub(crate) type ScrollHandler = Rc<dyn Fn(&ScrollEvent) -> bool>;
pub(crate) type VisibleHandler = Rc<dyn Fn(Visible)>;

/// What a node does with input.
#[derive(Default, Clone)]
pub(crate) struct Handlers {
    // pointer
    pub(crate) on_click: Option<ClickHandler>,
    pub(crate) on_press: Option<PressHandler>,
    pub(crate) on_release: Option<ReleaseHandler>,
    pub(crate) on_drag: Option<DragHandler>,
    pub(crate) on_pointer_move: Option<MoveHandler>,
    pub(crate) on_hover: Option<HoverHandler>,
    pub(crate) on_scroll: Option<ScrollHandler>,
    // keyboard
    pub(crate) on_key: Option<KeyHandler>,
    // other
    pub(crate) on_visible: Option<VisibleHandler>,
}

impl Handlers {
    pub(crate) fn takes_pointer(&self) -> bool {
        self.on_click.is_some()
            || self.on_press.is_some()
            || self.on_release.is_some()
            || self.on_drag.is_some()
            || self.on_pointer_move.is_some()
            || self.on_hover.is_some()
            || self.on_scroll.is_some()
    }

    /// Whether the node needs the press kept for a later click, drag or release.
    pub(crate) fn wants_gesture(&self) -> bool {
        self.on_click.is_some() || self.on_drag.is_some() || self.on_release.is_some()
    }
}

/// A scroll wheel turn or touchpad swipe over a node (see
/// [`Element::on_scroll`](crate::Element::on_scroll)).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScrollEvent {
    /// Horizontal amount: positive scrolls right (content moves left).
    pub dx: f32,
    /// Vertical amount: positive scrolls down (content moves up).
    pub dy: f32,
    /// From a mouse wheel, which turns in notches: 15 per notch. Otherwise
    /// (touchpad, trackpoint) logical pixels of finger motion.
    pub wheel: bool,
}

// TODO: contemplate moving to `shellous-types` and making PointerButton in
// `shellous-wayland/src/event.rs` have `button: MouseButton`
/// A mouse button, from its Linux input event code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Right,
    Middle,
    Back,
    Forward,
    /// Any other button, with its raw event code.
    Other(u32),
}

impl MouseButton {
    pub(crate) fn from_code(code: u32) -> Self {
        match code {
            0x110 => Self::Left,
            0x111 => Self::Right,
            0x112 => Self::Middle,
            0x113 | 0x116 => Self::Back, // BTN_SIDE (typically also used for BTN_BACK), BTN_BACK
            0x114 | 0x115 => Self::Forward, // BTN_EXTRA (typically also used for BTN_FORWARD), BTN_FORWARD
            _ => Self::Other(code),
        }
    }
}

#[derive(Debug)]
pub struct PointerEvent {
    pub button: MouseButton,
    pub x: f32,
    pub y: f32,
}

#[derive(Debug)]
pub struct ClickEvent {
    pub pointer: PointerEvent,
    pub count: u32, // for double clicks
}

#[derive(Debug)]
pub struct PressEvent {
    pub pointer: PointerEvent,
}

#[derive(Debug)]
pub struct DragEvent {
    pub pointer: PointerEvent,
    pub dx: f32,
    pub dy: f32,
}

#[derive(Debug)]
pub struct PointerMove {
    pub x: f32,
    pub y: f32,
}

/// Where a node is relative to what can be seen (see
/// [`Element::on_visible`](crate::Element::on_visible)).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Visible {
    /// On screen or close to it: within half the visible area's size of it
    /// (the clipping ancestor's box, or the surface). It turns false only
    /// past twice that size, so scrolling back and forth near the edge does
    /// not flip it.
    pub near: bool,
    /// At least partly inside the visible area and the surface (implies
    /// `near`). Lets a loader put what can be seen ahead of what is only
    /// close to it.
    pub on_screen: bool,
    /// The node's size in buffer pixels (its layout size times the surface
    /// scale): the size to decode an image at to show it sharply.
    pub size: Size,
}

/// What a node drew last frame, to detect changes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Drawn {
    pub(super) hash: u64,
    /// Union of the node's quads, buffer pixels.
    pub(super) bbox: Edges,
}

/// What a node inherits from its ancestors when painted.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct PaintCtx {
    /// The parent's layout position, absolute logical pixels.
    pub(super) origin: (f32, f32),
    /// Accumulated translate of the ancestors.
    pub(super) offset: (f32, f32),
    /// Accumulated opacity of the ancestors.
    pub(super) opacity: f32,
    /// Intersection of the clipping ancestors' boxes, buffer pixels.
    /// `None`: not clipped.
    pub(super) clip: Option<Edges>,
}

pub(super) const ROOT_CTX: PaintCtx =
    PaintCtx { origin: (0.0, 0.0), offset: (0.0, 0.0), opacity: 1.0, clip: None };

pub(crate) struct Node {
    pub(super) parent: Option<NodeId>,
    pub(super) children: Vec<NodeId>,
    pub(super) style: LayoutStyle,
    pub(super) content: Content,
    pub(super) paint: Paint,
    /// Cursor shown while the pointer is over this node (`None`: inherit).
    pub(super) cursor: Option<CursorShape>,
    /// Content size (padding included). `None`: needs measuring.
    pub(super) measured: Option<(f32, f32)>,
    /// Children must be placed again even if this node's frame is unchanged.
    pub(super) arrange_dirty: bool,
    /// Position from layout, relative to the parent's top-left corner.
    pub(super) frame: Bounds,
    /// `frame` plus transforms: where it is drawn and hit.
    pub(super) visual: Bounds,
    pub(super) drawn: Option<Drawn>,
    /// This node's own quads in the display list: start and count.
    pub(super) range: (usize, usize),
    /// Context it was painted with, for in-place patches.
    pub(super) ctx: PaintCtx,
    /// Waiting in the patch list.
    pub(super) queued: bool,
    /// Painted at least once. Until then animated props apply instantly,
    /// so a freshly built view does not animate in from defaults.
    pub(super) ready: bool,
    pub(crate) handlers: Handlers,
    /// Its nearest scrolling ancestor keeps it in view (see
    /// [`Tree::set_reveal`](super::Tree::set_reveal)).
    pub(super) reveal: bool,
    /// What its `on_visible` handler was last told.
    pub(super) visible: Option<Visible>,
    /// Per axis (x, y): glides to a new content size instead of jumping,
    /// while that axis is `Fit` and its width or height binding animates.
    pub(super) fit_glide: [Option<FitGlide>; 2],
    /// How it leaves when removed (see [`Element::exit`](crate::Element::exit)).
    pub(super) exit: Option<Box<(Look, Transition)>>,
    /// Removed, animating out: drawn where it was, out of the layout, and
    /// deleted once its animations end ([`Tree::remove`](super::Tree::remove)).
    pub(super) leaving: bool,
}

/// A `Fit` axis that glides to each new content size.
#[derive(Debug, Clone, Copy)]
pub(super) struct FitGlide {
    pub(super) transition: Transition,
    /// The content size last aimed at...
    pub(super) target: Option<f32>,
    /// ...and the size laid out with on the way there.
    pub(super) shown: Option<f32>,
}
