//! Views: temporary, typed descriptions that build into retained nodes.
//!
//! Builders run once, when a view is mounted. Each prop is bound by what
//! it was given: a plain value is written once, a signal or memo gets one
//! fixed subscription, a closure gets one effect. Animated values go
//! through the tree's animator.

use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::Hash;
use std::rc::{Rc, Weak};

use shellous_image::{Fit, Image};
use shellous_reactive::{Owner, ReadSignal, Signal, create_root, effect, signal, untrack};
use shellous_text::Font;
use shellous_types::{Corner, KeyEvent, Rgba};

use crate::anim::{Look, Transition};
use crate::bind::{Bind, Convert, IntoBind, Source};
use crate::style::{Align, AlignSelf, Corners, Direction, Insets, Justify, LayoutStyle, Length};
use crate::tree::{
    Content, Handlers, ImageContent, NodeId, ScrollEvent, ScrollTo, Slot, Text, Tree, Viewport,
    Visible, slot,
};

/// Something that can be built into nodes.
pub trait View: 'static {
    fn build(self, cx: &mut BuildCx) -> NodeId;
}

/// A function returning a view is a view. It runs at build time, inside the
/// view's reactive owner, so signals and memos it creates are disposed with
/// the view. Mount `bar` (a `fn() -> impl View`) rather than `bar()` when
/// `bar` creates state.
impl<F, V> View for F
where
    F: FnOnce() -> V + 'static,
    V: View,
{
    fn build(self, cx: &mut BuildCx) -> NodeId {
        self().build(cx)
    }
}

/// Object-safe [`View`], for heterogeneous children.
trait AnyView {
    fn build_boxed(self: Box<Self>, cx: &mut BuildCx) -> NodeId;
}

impl<V: View> AnyView for V {
    fn build_boxed(self: Box<Self>, cx: &mut BuildCx) -> NodeId {
        (*self).build(cx)
    }
}

/// Passed to [`View::build`]: creates nodes and binds props to them.
#[derive(Clone)]
pub struct BuildCx {
    tree: Weak<RefCell<Tree>>,
}

impl BuildCx {
    pub(crate) fn new(tree: Weak<RefCell<Tree>>) -> Self {
        Self { tree }
    }

    fn with_tree<R>(&self, f: impl FnOnce(&mut Tree) -> R) -> Option<R> {
        self.tree.upgrade().map(|tree| f(&mut tree.borrow_mut()))
    }

    /// Feeds `source` into `apply`, which runs with the tree borrowed: once
    /// now for a plain value, on every change for a signal or closure.
    fn bind<T: 'static>(&self, source: Source<T>, mut apply: impl FnMut(&mut Tree, T) + 'static) {
        match source {
            Source::Static(v) => {
                self.with_tree(|t| apply(t, v));
            }
            Source::Signal(subscribe) => {
                let tree = self.tree.clone();
                subscribe(Box::new(move |v| {
                    if let Some(tree) = tree.upgrade() {
                        apply(&mut tree.borrow_mut(), v);
                    }
                }));
            }
            Source::Computed(f) => {
                let tree = self.tree.clone();
                effect(move || {
                    let v = f();
                    if let Some(tree) = tree.upgrade() {
                        apply(&mut tree.borrow_mut(), v);
                    }
                });
            }
        }
    }

    /// Like [`BuildCx::bind`], but `apply` runs without the tree borrowed and
    /// untracked, so it can build views and dispose scopes.
    fn bind_raw<T: 'static>(&self, source: Source<T>, mut apply: impl FnMut(T) + 'static) {
        match source {
            Source::Static(v) => apply(v),
            Source::Signal(subscribe) => {
                subscribe(Box::new(apply));
            }
            Source::Computed(f) => {
                effect(move || {
                    let v = f();
                    untrack(|| apply(v));
                });
            }
        }
    }

    /// Binds an animatable prop.
    fn bind_slot<S: Slot>(&self, id: NodeId, bind: Bind<S::T>) {
        let transition = bind.transition;
        self.bind(bind.source, move |tree, v| {
            tree.animate_to::<S>(id, v, transition);
        });
    }

    /// Binds a prop that cannot animate.
    fn bind_plain<T: 'static>(
        &self,
        id: NodeId,
        bind: Bind<T>,
        set: fn(&mut Tree, NodeId, T) -> bool,
    ) {
        self.bind(bind.source, move |tree, v| {
            set(tree, id, v);
        });
    }
}

/// The props an element was given. Boxed: one allocation per element at
/// build time, and builder calls move a pointer instead of the struct.
#[derive(Default)]
struct Props {
    width: Option<Bind<Length>>,
    height: Option<Bind<Length>>,
    padding: Option<Bind<Insets>>,
    gap: Option<Bind<f32>>,
    grow: Option<Bind<f32>>,
    align: Option<Bind<Align>>,
    align_self: Option<Bind<AlignSelf>>,
    justify: Option<Bind<Justify>>,
    background: Option<Bind<Rgba>>,
    radius: Option<Bind<Corners>>,
    border_width: Option<Bind<f32>>,
    border_color: Option<Bind<Rgba>>,
    opacity: Option<Bind<f32>>,
    translate_x: Option<Bind<f32>>,
    translate_y: Option<Bind<f32>>,
    text: Option<Bind<String>>,
    font: Option<Font>,
    font_size: Option<Bind<f32>>,
    fillet: Option<Corner>,
    color: Option<Bind<Rgba>>,
    image: Option<Bind<Option<Image>>>,
    fit: Option<Bind<Fit>>,
    clip: bool,
    reveal: Option<Bind<bool>>,
    enter: Option<(Look, Transition)>,
    exit: Option<(Look, Transition)>,
}

/// A node: a box that lays out children, paints a background and border
/// and reacts to the pointer, or a text or image leaf. Built by [`row`],
/// [`column`], [`zstack`], [`rect`], [`fillet`], [`spacer`], [`text`] and
/// [`image`].
///
/// Every setter takes a plain value, a signal, a memo or a closure; most
/// also take an animated value ([`animated`](crate::animated)):
///
/// ```
/// use shellous_reactive::signal;
/// use shellous_types::Rgba;
/// use shellous_ui::{Align, Animate, rect, row, text};
///
/// let hovered = signal(false);
/// let bar = row()
///     .height(32)
///     .padding((8, 4))
///     .gap(8)
///     .align(Align::Center)
///     .background((move || if hovered.get() { Rgba::hex(0x45475aff) } else { Rgba::hex(0x1e1e2eff) }).tween(120))
///     .on_hover(move |h| hovered.set(h))
///     .child(rect().size(24, 24).radius(6).background(Rgba::hex(0xf38ba8ff)))
///     .child(text("hello").font_size(13));
/// ```
pub struct Element {
    style: LayoutStyle,
    leaf: Leaf,
    props: Box<Props>,
    children: Vec<Box<dyn AnyView>>,
    handlers: Handlers,
}

fn element(direction: Direction) -> Element {
    Element {
        style: LayoutStyle { direction, ..LayoutStyle::default() },
        leaf: Leaf::None,
        props: Box::default(),
        children: Vec::new(),
        handlers: Handlers::default(),
    }
}

/// Lays children out left to right.
pub fn row() -> Element {
    element(Direction::Row)
}

/// Lays children out top to bottom.
pub fn column() -> Element {
    element(Direction::Column)
}

/// Overlays children in the same box, later ones on top. Each child is
/// placed with [`Element::align`] on both axes (default: stretched to fill).
pub fn zstack() -> Element {
    element(Direction::ZStack)
}

/// A plain box: background, border, size. Children go top to bottom as in
/// a [`column`]; for anything laid out, use [`row`] or [`column`].
pub fn rect() -> Element {
    column()
}

/// A concave corner piece: a `radius`-sized square, filled except a quarter
/// circle centred on the corner opposite `filled`. Put it against a panel
/// so the panel's edge curves inward into the next edge, e.g. a bar panel
/// flowing into the screen's top edge:
///
/// ```
/// # use shellous_ui::{Corner, Corners, fillet, row, Align};
/// # use shellous_types::Rgba;
/// let bg = Rgba::hex(0x1e1e2eff);
/// // A panel with a round bottom-right corner whose top edge continues
/// // to the right in a curve.
/// row()
///     .align(Align::Start)
///     .child(row().size(120, 32).background(bg).radius(Corners::bottom_right(14.0)))
///     .child(fillet(Corner::TopLeft, 14).background(bg));
/// ```
///
/// One extra quad, as cheap as a rect. Only `background` paints it.
pub fn fillet(filled: Corner, radius: impl Convert<f32>) -> Element {
    let radius = radius.convert();
    let mut element = rect().size(radius, radius);
    element.props.fillet = Some(filled);
    element
}

/// Takes up the free space along its parent's main axis.
pub fn spacer() -> Element {
    rect().grow(1)
}

/// A line of text (`\n` for more lines). Sized to the text; vertically
/// centered if its box is taller. `content` is a string, a signal, a memo
/// or a closure:
///
/// ```
/// # use shellous_reactive::signal;
/// # use shellous_ui::text;
/// let count = signal(3);
/// let label = text(move || format!("{} windows", count.get()));
/// ```
pub fn text<M>(content: impl IntoBind<String, M>) -> Element {
    let mut element = element(Direction::Column);
    element.leaf = Leaf::Text;
    element.props.text = Some(content.into_bind());
    element
}

/// An image, by default covering its box ([`Element::fit`] changes that),
/// with the box's corner radii, under its border and over its background.
/// Without a size it takes the image's: one logical pixel per image pixel.
///
/// `src` is an [`Image`], an `Option<Image>` (`None` draws nothing), a
/// signal or a closure. Switching to an image of the same size only
/// repaints; nothing is laid out again.
///
/// ```no_run
/// # use shellous_reactive::signal;
/// # use shellous_ui::{Image, image};
/// let wallpaper = signal(Image::open("wall.jpg").ok());
/// let view = image(wallpaper).size(320, 180).radius(12);
/// ```
///
/// [`Image::open`] decodes right away, on the calling thread. To show a
/// file without making the UI wait, `shellous::image_file` reads and
/// decodes it in the background, at the size it is shown.
pub fn image<M>(src: impl IntoBind<Option<Image>, M>) -> Element {
    let mut element = element(Direction::Column);
    element.leaf = Leaf::Image;
    element.props.image = Some(src.into_bind());
    element
}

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

/// What kind of leaf an element is, if any.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Leaf {
    None,
    Text,
    Image,
    /// A scroll box ([`Scroll`]), scrolling `(x, y)`.
    Viewport(bool, bool),
}

macro_rules! setter {
    ($(#[$doc:meta])* $name:ident: $ty:ty) => {
        $(#[$doc])*
        pub fn $name<M>(mut self, v: impl IntoBind<$ty, M>) -> Self {
            self.props.$name = Some(v.into_bind());
            self
        }
    };
}

impl Element {
    // Layout. Changing these re-measures this node and its ancestors only.

    setter!(
        /// Width: pixels, [`pct`](crate::pct), [`fill`](crate::fill) or
        /// [`fit`](crate::fit) (the default). Animated pixel widths glide
        /// from one length to the next, re-laying out the children on the
        /// way. An animated `fit()` glides the box to each new content width
        /// (a new text, a child added or removed) while the children keep
        /// their own size; `pct` and `fill` jump.
        ///
        /// While the box is narrower than its content, the content sticks
        /// out: add [`clip`](Element::clip) to cut it, and choose the side it
        /// sticks out on with [`justify`](Element::justify) (`End`: past the
        /// start). For a panel on the right edge whose text grows leftward:
        ///
        /// ```
        /// # use shellous_reactive::signal;
        /// # use shellous_ui::{Animate, Justify, fit, motion, row, text};
        /// let title = signal(String::from("editor"));
        /// let panel = row().width(fit().animate(motion::NORMAL)).justify(Justify::End).clip().child(text(title));
        /// ```
        width: Length
    );
    setter!(
        /// Height; see [`Element::width`].
        height: Length
    );
    setter!(
        /// Inner spacing: one value for all sides, `(x, y)` or
        /// `(left, top, right, bottom)`.
        padding: Insets
    );
    setter!(
        /// Space between children.
        gap: f32
    );
    setter!(
        /// Share of the parent's free main-axis space, when this node's size
        /// on that axis is `Fit` (the default).
        grow: f32
    );
    setter!(
        /// Cross-axis alignment of children (both axes in a [`zstack`]).
        align: Align
    );
    setter!(
        /// Where this node sits in its parent, overriding the parent's
        /// `align`: an [`Align`] for both axes or `(x, y)`. See [`AlignSelf`].
        align_self: AlignSelf
    );
    setter!(
        /// Main-axis distribution of children.
        justify: Justify
    );

    /// Width and height at once.
    pub fn size<MW, MH>(
        self,
        width: impl IntoBind<Length, MW>,
        height: impl IntoBind<Length, MH>,
    ) -> Self {
        self.width(width).height(height)
    }

    // Paint. Changing these repaints only this node.

    setter!(background: Rgba);
    setter!(
        /// Corner radii: one number for all corners,
        /// `(top_left, top_right, bottom_right, bottom_left)` or a
        /// [`Corners`]. Each is clamped to half the shorter side.
        radius: Corners
    );
    setter!(
        /// Border thickness, drawn inside the box.
        border_width: f32
    );
    setter!(border_color: Rgba);

    /// Border width and color at once.
    pub fn border<MW, MC>(
        self,
        width: impl IntoBind<f32, MW>,
        color: impl IntoBind<Rgba, MC>,
    ) -> Self {
        self.border_width(width).border_color(color)
    }

    // Transforms. Cheapest to animate: no layout, children follow.

    setter!(
        /// Opacity of this node and its children, `0.0..=1.0`.
        opacity: f32
    );
    setter!(
        /// Horizontal offset after layout. Does not move siblings.
        translate_x: f32
    );
    setter!(
        /// Vertical offset after layout. Does not move siblings.
        translate_y: f32
    );

    // Text. Only affect `text(..)` nodes.

    /// Font for this text. Without one, the thread's default font is used.
    pub fn font(mut self, font: &Font) -> Self {
        self.props.font = Some(font.clone());
        self
    }

    setter!(
        /// Font size in logical pixels (default 14). A change relayouts.
        font_size: f32
    );
    setter!(
        /// Text color (default white). A change only repaints.
        color: Rgba
    );

    // Image. Only affects `image(..)` nodes.

    setter!(
        /// How the image fills its box (default [`Fit::Cover`]). A change
        /// only repaints.
        fit: Fit
    );

    // Input.

    /// Called on left click (press) inside this node, unless a child with
    /// its own handler took it.
    pub fn on_click(mut self, f: impl Fn() + 'static) -> Self {
        self.handlers.on_click = Some(Rc::new(f));
        self
    }

    /// Called with `true` when the pointer enters this node and `false` when
    /// it leaves. Entering a child keeps the parent hovered.
    pub fn on_hover(mut self, f: impl Fn(bool) + 'static) -> Self {
        self.handlers.on_hover = Some(Rc::new(f));
        self
    }

    /// Called with keys typed while this surface has keyboard focus (see
    /// `KeyboardInteractivity` on the surface). Return true when the key was
    /// used: it then goes no further. Keys reach handlers children first,
    /// later siblings before earlier ones, the root last.
    ///
    /// Presses, repeats and releases all arrive; most handlers act on
    /// [`KeyEvent::is_down`] only:
    ///
    /// ```
    /// # use shellous_reactive::signal;
    /// # use shellous_ui::{Keysym, row};
    /// let selected = signal(0usize);
    /// let grid = row().on_key(move |key| {
    ///     if !key.is_down() {
    ///         return false;
    ///     }
    ///     match key.keysym {
    ///         Keysym::Left | Keysym::h => selected.update(|i| *i = i.saturating_sub(1)),
    ///         Keysym::Right | Keysym::l => selected.update(|i| *i += 1),
    ///         _ => return false,
    ///     }
    ///     true
    /// });
    /// ```
    pub fn on_key(mut self, f: impl Fn(&KeyEvent) -> bool + 'static) -> Self {
        self.handlers.on_key = Some(Rc::new(f));
        self
    }

    /// Called when the wheel or touchpad scrolls over this node, before
    /// anything inside a scrolling ancestor moves. Return true when used:
    /// it then goes no further. Nodes deeper in the tree get it first.
    ///
    /// ```
    /// # use shellous_reactive::signal;
    /// # use shellous_ui::{row, text};
    /// let volume = signal(50i32);
    /// let widget = row()
    ///     .on_scroll(move |s| {
    ///         volume.update(|v| *v = (*v - s.dy.signum() as i32 * 5).clamp(0, 100));
    ///         true
    ///     })
    ///     .child(text(move || format!("{}%", volume.get())));
    /// ```
    pub fn on_scroll(mut self, f: impl Fn(&ScrollEvent) -> bool + 'static) -> Self {
        self.handlers.on_scroll = Some(Rc::new(f));
        self
    }

    /// Called with where this node is relative to what can be seen: whether
    /// it is near (inside a scrolling or clipping box, or on the surface) and
    /// whether it is on screen, and its size in buffer pixels. Called after
    /// the frame that changed any of these, and once after the first frame.
    ///
    /// Each call adds a handler; all of them are called, in the order they
    /// were added. So watching a view that already watches itself (such as
    /// `shellous::image_file`) leaves what it does alone.
    ///
    /// For loading things only while they could be seen, at the size they
    /// are shown at:
    ///
    /// ```
    /// # use shellous_reactive::signal;
    /// # use shellous_types::Size;
    /// # use shellous_ui::image;
    /// let wanted = signal(None::<Size>);
    /// // `set_if_changed`: a call for a field this ignores (`on_screen`)
    /// // leaves `wanted`, and whatever follows it, alone.
    /// let thumb = image(None).size(224, 126).on_visible(move |v| {
    ///     wanted.set_if_changed(v.near.then_some(v.size));
    /// });
    /// // A worker decodes the file at `wanted` while it is `Some`, and the
    /// // image is dropped (freeing it) when it turns `None`.
    /// ```
    pub fn on_visible(mut self, f: impl Fn(Visible) + 'static) -> Self {
        self.handlers.on_visible = Some(match self.handlers.on_visible.take() {
            Some(first) => Rc::new(move |v| {
                first(v);
                f(v);
            }),
            None => Rc::new(f),
        });
        self
    }

    // Clipping and scrolling.

    /// Draws the children only inside this box (a rectangle: rounded
    /// corners do not clip). Clipped-out parts take no clicks either, and
    /// children entirely outside cost nothing to draw.
    pub fn clip(mut self) -> Self {
        self.props.clip = true;
        self
    }

    /// While `when` is true, the nearest [`scroll_y`] (or [`scroll_x`])
    /// around this node moves to show it whenever `when` turns true: as
    /// little as needed, keeping the scroll box's padding as a margin. For
    /// keyboard selection:
    ///
    /// ```
    /// # use shellous_reactive::signal;
    /// # use shellous_ui::{column, fill, rect, scroll_y};
    /// let selected = signal(0usize);
    /// let list = scroll_y(column().children(
    ///     (0..100).map(|i| rect().height(40).scroll_into_view(move || selected.get() == i)),
    /// ))
    /// .height(fill());
    /// ```
    pub fn scroll_into_view<M>(mut self, when: impl IntoBind<bool, M>) -> Self {
        self.props.reveal = Some(when.into_bind());
        self
    }

    // Arriving and leaving.

    /// Arrives from `look` when it first appears: its first frame shows the
    /// look, then it animates to its own values with `transition`. With
    /// [`show`], [`each`] or [`keyed`], each new branch, item or value
    /// arrives this way; on the node they build (the outermost element).
    ///
    /// ```
    /// # use shellous_ui::{look, motion, text};
    /// let label = text("saved").enter(look().opacity(0.0).translate_y(-4.0), motion::NORMAL);
    /// ```
    pub fn enter(mut self, look: Look, transition: impl Into<Transition>) -> Self {
        self.props.enter = Some((look, transition.into()));
        self
    }

    /// Leaves to `look` when removed by [`show`], [`each`] or [`keyed`]:
    /// it animates there with `transition`, then goes away. While leaving it
    /// takes no input and no room (its siblings move at once) and stays drawn
    /// where it was. With [`Element::enter`] on a [`keyed`] text, a new text
    /// cross-fades with the old:
    ///
    /// ```
    /// # use shellous_reactive::signal;
    /// # use shellous_ui::{keyed, look, motion, row, text};
    /// let title = signal(Some(String::from("editor")));
    /// let panel = row().child(keyed(title, |t| {
    ///     text(t).enter(look().opacity(0.0), motion::NORMAL).exit(look().opacity(0.0), motion::FAST)
    /// }));
    /// ```
    pub fn exit(mut self, look: Look, transition: impl Into<Transition>) -> Self {
        self.props.exit = Some((look, transition.into()));
        self
    }

    // Children.

    pub fn child(mut self, view: impl View) -> Self {
        self.children.push(Box::new(view));
        self
    }

    pub fn children<V: View>(mut self, views: impl IntoIterator<Item = V>) -> Self {
        self.children.extend(views.into_iter().map(|v| Box::new(v) as Box<dyn AnyView>));
        self
    }
}

impl View for Element {
    fn build(self, cx: &mut BuildCx) -> NodeId {
        let Self { style, leaf, props, children, handlers } = self;
        let content = match leaf {
            Leaf::None => Content::Box,
            Leaf::Text => Content::Text(Text::default()),
            Leaf::Image => Content::Image(ImageContent::default()),
            Leaf::Viewport(x, y) => Content::Viewport(Viewport::new(x, y)),
        };
        let id = cx
            .with_tree(|t| t.create(style, content, handlers))
            .expect("tree alive while building");

        let Props {
            width,
            height,
            padding,
            gap,
            grow,
            align,
            align_self,
            justify,
            background,
            radius,
            border_width,
            border_color,
            opacity,
            translate_x,
            translate_y,
            text,
            font,
            font_size,
            fillet,
            color,
            image,
            fit,
            clip,
            reveal,
            enter,
            exit,
        } = *props;

        // An animated width or height also glides a `Fit` box to each new
        // content size (`Fit` itself has no number to interpolate).
        for (axis, bind) in [&width, &height].into_iter().enumerate() {
            if let Some(transition) = bind.as_ref().and_then(|b| b.transition) {
                cx.with_tree(|t| t.set_fit_glide(id, axis, transition));
            }
        }

        macro_rules! animatable {
            ($($value:ident => $slot:ty),* $(,)?) => {$(
                if let Some(bind) = $value {
                    cx.bind_slot::<$slot>(id, bind);
                }
            )*};
        }
        animatable! {
            width => slot::Width,
            height => slot::Height,
            gap => slot::Gap,
            grow => slot::Grow,
            background => slot::Background,
            radius => slot::Radius,
            border_width => slot::BorderWidth,
            border_color => slot::BorderColor,
            opacity => slot::Opacity,
            translate_x => slot::TranslateX,
            translate_y => slot::TranslateY,
            font_size => slot::FontSize,
            color => slot::TextColor,
        }
        if let Some(bind) = padding {
            cx.bind_plain(id, bind, |t, id, v| t.update_layout(id, |s| s.padding = v));
        }
        if let Some(bind) = align_self {
            cx.bind_plain(id, bind, |t, id, v| t.update_layout(id, |s| s.align_self = Some(v)));
        }
        if let Some(filled) = fillet {
            cx.with_tree(|t| t.update_paint(id, |p| p.fillet = Some(filled)));
        }
        if let Some(bind) = align {
            cx.bind_plain(id, bind, |t, id, v| t.update_layout(id, |s| s.align = v));
        }
        if let Some(bind) = justify {
            cx.bind_plain(id, bind, |t, id, v| t.update_layout(id, |s| s.justify = v));
        }
        if let Some(font) = font {
            cx.with_tree(|t| t.set_font(id, font));
        }
        if let Some(bind) = text {
            cx.bind_plain(id, bind, Tree::set_text);
        }
        if let Some(bind) = image {
            cx.bind_plain(id, bind, Tree::set_image);
        }
        if let Some(bind) = fit {
            cx.bind_plain(id, bind, Tree::set_fit);
        }
        if clip {
            cx.with_tree(|t| t.update_paint(id, |p| p.clip = true));
        }
        if let Some(bind) = reveal {
            cx.bind_plain(id, bind, Tree::set_reveal);
        }
        // After the bindings, so arriving ends at their values.
        if let Some((look, transition)) = enter {
            cx.with_tree(|t| t.enter(id, &look, transition));
        }
        if let Some((look, transition)) = exit {
            cx.with_tree(|t| t.set_exit(id, look, transition));
        }

        if !children.is_empty() {
            let ids: Vec<NodeId> = children.into_iter().map(|c| c.build_boxed(cx)).collect();
            cx.with_tree(|t| t.set_children(id, &ids));
        }
        id
    }
}

/// A part of the tree that changes shape: [`show`], [`either`], [`each`].
///
/// It adds no box of its own: in layout its children count as children of
/// the enclosing container. Each branch or item it builds gets its own
/// reactive scope, disposed (with its nodes) when it goes away.
pub struct Dynamic {
    setup: Setup,
}

impl View for Dynamic {
    fn build(self, cx: &mut BuildCx) -> NodeId {
        let id = cx
            .with_tree(|t| t.create(LayoutStyle::default(), Content::Fragment, Handlers::default()))
            .expect("tree alive while building");
        (self.setup)(cx, id);
        id
    }
}

/// Builds a dynamic view's contents into its fragment node.
type Setup = Box<dyn FnOnce(&BuildCx, NodeId)>;
/// What a `show`/`either`/`keyed` shows: the value it was built for, and
/// what it built for it.
type SwitchState<T> = Rc<RefCell<Option<(T, Option<Mounted>)>>>;
/// The items of an `each`, in order, by key.
type Items<K, T> = Rc<RefCell<Vec<(K, Item<T>)>>>;

/// One item of an `each`: its value (updated in place) and what it built.
struct Item<T: 'static> {
    value: Signal<T>,
    mounted: Mounted,
}

/// A built branch or item: its scope and its node.
struct Mounted {
    owner: Owner,
    node: NodeId,
}

impl Mounted {
    /// Builds `view` under a new scope owned by `parent`.
    fn build<V: View>(cx: &BuildCx, parent: Owner, view: impl FnOnce() -> V) -> Self {
        let mut cx = cx.clone();
        let (node, owner) = parent.run_in(|| create_root(|| view().build(&mut cx)));
        Self { owner, node }
    }

    fn dispose(self, cx: &BuildCx) {
        self.owner.dispose();
        cx.with_tree(|t| t.remove(self.node));
    }
}

/// Shows `view` while `when` is true. The view is built when `when` turns
/// true and disposed, with everything it created, when it turns false.
pub fn show<M, V: View>(when: impl IntoBind<bool, M>, view: impl Fn() -> V + 'static) -> Dynamic {
    switch(when.into_bind(), |on| *on, move |_| view())
}

/// Shows `then` while `when` is true and `otherwise` while it is false.
/// Only the active branch exists; switching disposes the other.
pub fn either<M, A: View, B: View>(
    when: impl IntoBind<bool, M>,
    then: impl Fn() -> A + 'static,
    otherwise: impl Fn() -> B + 'static,
) -> Dynamic {
    enum Branch<A, B> {
        Then(A),
        Otherwise(B),
    }
    impl<A: View, B: View> View for Branch<A, B> {
        fn build(self, cx: &mut BuildCx) -> NodeId {
            match self {
                Self::Then(a) => a.build(cx),
                Self::Otherwise(b) => b.build(cx),
            }
        }
    }
    switch(
        when.into_bind(),
        |_| true,
        move |on| if on { Branch::Then(then()) } else { Branch::Otherwise(otherwise()) },
    )
}

/// Shows `view(value)` while `value` is `Some`, and builds it again (in a
/// new scope, disposing the old one) each time the value changes. Nothing
/// while `None`. With [`Element::enter`], each new value arrives animated:
///
/// ```
/// # use shellous_reactive::signal;
/// # use shellous_ui::{keyed, look, motion, row, text};
/// let title = signal(Some(String::from("editor")));
/// let panel = row().child(keyed(title, |t| text(t).enter(look().opacity(0.0), motion::NORMAL)));
/// ```
pub fn keyed<T, M, V>(
    value: impl IntoBind<Option<T>, M>,
    view: impl Fn(T) -> V + 'static,
) -> Dynamic
where
    T: Clone + PartialEq + 'static,
    V: View,
{
    switch(value.into_bind(), Option::is_some, move |v: Option<T>| {
        view(v.expect("built only while Some"))
    })
}

/// Rebuilds the fragment's single child when `value` changes, if `exists`
/// says there is one for the new value. `build` runs inside the child's
/// own scope, so whatever it creates is disposed with it.
fn switch<T: Clone + PartialEq + 'static, V: View>(
    value: Bind<T>,
    exists: impl Fn(&T) -> bool + 'static,
    build: impl Fn(T) -> V + 'static,
) -> Dynamic {
    Dynamic {
        setup: Box::new(move |cx, fragment| {
            let (_, scope) = create_root(|| ());
            let current: SwitchState<T> = Rc::default();
            let cx_inner = cx.clone();
            cx.bind_raw(value.source, move |value: T| {
                let mut current = current.borrow_mut();
                if current.as_ref().is_some_and(|(was, _)| *was == value) {
                    return;
                }
                if let Some((_, Some(old))) = current.take() {
                    old.dispose(&cx_inner);
                }
                let mounted = exists(&value)
                    .then(|| Mounted::build(&cx_inner, scope, || build(value.clone())));
                let children: &[NodeId] = match &mounted {
                    Some(m) => std::slice::from_ref(&m.node),
                    None => &[],
                };
                cx_inner.with_tree(|t| t.set_children(fragment, children));
                *current = Some((value, mounted));
            });
        }),
    }
}

/// One view per item of `items`, matched across updates by `key`.
///
/// When `items` changes, items whose key is still present keep their nodes
/// and scope (they are only moved), new keys are built, and removed keys
/// are disposed. Each item view gets its item as a signal, updated in place
/// when an item with the same key changes.
///
/// ```
/// # use shellous_reactive::signal;
/// # use shellous_ui::{each, row, text};
/// let workspaces = signal(vec![(1, "web"), (2, "code")]);
/// let list = row().child(each(workspaces, |ws| ws.0, |ws| text(move || ws.get().1)));
/// ```
pub fn each<T, K, V, M>(
    items: impl IntoBind<Vec<T>, M>,
    key: impl Fn(&T) -> K + 'static,
    item: impl Fn(ReadSignal<T>) -> V + 'static,
) -> Dynamic
where
    T: Clone + PartialEq + 'static,
    K: Eq + Hash + 'static,
    V: View,
{
    let items = items.into_bind();
    Dynamic {
        setup: Box::new(move |cx, fragment| {
            let (_, scope) = create_root(|| ());
            let state: Items<K, T> = Rc::default();
            let cx_inner = cx.clone();
            cx.bind_raw(items.source, move |values: Vec<T>| {
                let mut state = state.borrow_mut();
                let mut old: HashMap<K, Item<T>> = HashMap::with_capacity(state.len());
                for (k, existing) in state.drain(..) {
                    // A duplicate key replaced the earlier item: dispose the loser.
                    if let Some(displaced) = old.insert(k, existing) {
                        displaced.mounted.dispose(&cx_inner);
                    }
                }

                let mut next = Vec::with_capacity(values.len());
                for value in values {
                    let k = key(&value);
                    let kept = match old.remove(&k) {
                        Some(existing) => {
                            existing.value.set_if_changed(value);
                            existing
                        }
                        None => {
                            // The item's signal lives in the item's own scope.
                            let mut value_signal = None;
                            let mounted = Mounted::build(&cx_inner, scope, || {
                                let s = signal(value);
                                value_signal = Some(s);
                                item(s.read_only())
                            });
                            Item { value: value_signal.expect("set while building"), mounted }
                        }
                    };
                    next.push((k, kept));
                }
                for (_, gone) in old {
                    gone.mounted.dispose(&cx_inner);
                }

                let ids: Vec<NodeId> = next.iter().map(|(_, i)| i.mounted.node).collect();
                cx_inner.with_tree(|t| t.set_children(fragment, &ids));
                *state = next;
            });
        }),
    }
}
