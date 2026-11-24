//! Builders. They run once, when a view is mounted, and turn into nodes.
//! Reactive props become effects that write one property of one node.

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use shellous_reactive::{IntoProp, Prop, Signal};
use shellous_text::Font;
use shellous_types::Rgba;

use crate::style::{Align, Direction, Insets, Justify, LayoutStyle, Length};
use crate::tree::{ClickHandler, Content, HoverHandler, NodeId, Paint, Text, Tree};
use crate::value::{Convert, IntoValue};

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
pub struct BuildCx {
    tree: Weak<RefCell<Tree>>,
    /// Bumped whenever a prop changes the tree; the surface redraws on change.
    revision: Signal<u64>,
}

impl BuildCx {
    pub(crate) fn new(tree: Weak<RefCell<Tree>>, revision: Signal<u64>) -> Self {
        Self { tree, revision }
    }

    fn with_tree<R>(&self, f: impl FnOnce(&mut Tree) -> R) -> Option<R> {
        self.tree.upgrade().map(|tree| f(&mut tree.borrow_mut()))
    }

    /// Calls `apply` now and on every change of `prop`, bumping the revision
    /// when it reports a change. The tree is borrowed only inside `apply`,
    /// never while the prop's closure runs.
    fn bind<T: 'static>(&self, prop: Prop<T>, apply: impl Fn(&mut Tree, T) -> bool + 'static) {
        let tree = self.tree.clone();
        let revision = self.revision;
        prop.bind(move |value| {
            let Some(tree) = tree.upgrade() else { return };
            let changed = apply(&mut tree.borrow_mut(), value);
            // After the borrow ends: the write may run effects that touch the tree.
            if changed {
                revision.update(|r| *r = r.wrapping_add(1));
            }
        });
    }
}

type Binder = Box<dyn FnOnce(&BuildCx, NodeId)>;

/// A node: a container that lays out children, paints a background and
/// border and reacts to the pointer, or a text leaf. Built by [`row`],
/// [`column`], [`stack`], [`rect`], [`spacer`] and [`text`].
///
/// Every prop setter takes a plain value, a signal, a memo or a closure:
///
/// ```
/// use shellous_reactive::signal;
/// use shellous_types::Rgba;
/// use shellous_ui::{Align, row, rect, text};
///
/// let hovered = signal(false);
/// let bar = row()
///     .height(32)
///     .padding(4)
///     .gap(8)
///     .align(Align::Center)
///     .background(move || if hovered.get() { Rgba::hex(0x45475aff) } else { Rgba::hex(0x1e1e2eff) })
///     .on_hover(move |h| hovered.set(h))
///     .child(rect().width(24).height(24).radius(6).background(Rgba::hex(0xf38ba8ff)))
///     .child(text("hello").font_size(13));
/// ```
pub struct Element {
    style: LayoutStyle,
    is_text: bool,
    binders: Vec<Binder>,
    children: Vec<Box<dyn AnyView>>,
    on_click: Option<ClickHandler>,
    on_hover: Option<HoverHandler>,
}

fn container(direction: Direction) -> Element {
    Element {
        style: LayoutStyle { direction, ..LayoutStyle::default() },
        is_text: false,
        binders: Vec::new(),
        children: Vec::new(),
        on_click: None,
        on_hover: None,
    }
}

/// Lays children out left to right.
pub fn row() -> Element {
    container(Direction::Row)
}

/// Lays children out top to bottom.
pub fn column() -> Element {
    container(Direction::Column)
}

/// Overlays children in the same box, later ones on top. Each child is
/// placed with [`Element::align`] on both axes (default: stretched to fill).
pub fn stack() -> Element {
    container(Direction::Stack)
}

/// A plain box. Same as [`column`]; reads better for leaves.
pub fn rect() -> Element {
    column()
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
pub fn text<M>(content: impl IntoValue<String, M>) -> Element {
    let mut element = container(Direction::Column);
    element.is_text = true;
    element.text_prop(content.into_value(), |t, v| t.content = v)
}

impl Element {
    fn layout<T: 'static>(mut self, prop: Prop<T>, set: fn(&mut LayoutStyle, T)) -> Self {
        self.binders.push(Box::new(move |cx, id| {
            cx.bind(prop, move |tree, v| tree.update_layout(id, |s| set(s, v)));
        }));
        self
    }

    fn paint<T: 'static>(mut self, prop: Prop<T>, set: fn(&mut Paint, T)) -> Self {
        self.binders.push(Box::new(move |cx, id| {
            cx.bind(prop, move |tree, v| tree.update_paint(id, |p| set(p, v)));
        }));
        self
    }

    fn text_prop<T: 'static>(mut self, prop: Prop<T>, set: fn(&mut Text, T)) -> Self {
        self.binders.push(Box::new(move |cx, id| {
            cx.bind(prop, move |tree, v| tree.update_text(id, |t| set(t, v)));
        }));
        self
    }

    // Layout. Changing these re-measures this node and its ancestors only.

    pub fn width<M>(self, v: impl IntoValue<Length, M>) -> Self {
        self.layout(v.into_value(), |s, v| s.width = v)
    }

    pub fn height<M>(self, v: impl IntoValue<Length, M>) -> Self {
        self.layout(v.into_value(), |s, v| s.height = v)
    }

    /// Inner spacing on all sides.
    pub fn padding<M>(self, v: impl IntoValue<f32, M>) -> Self {
        self.layout(v.into_value(), |s, v| s.padding = Insets { left: v, right: v, top: v, bottom: v })
    }

    /// Inner spacing left and right.
    pub fn padding_x<M>(self, v: impl IntoValue<f32, M>) -> Self {
        self.layout(v.into_value(), |s, v| {
            s.padding.left = v;
            s.padding.right = v;
        })
    }

    /// Inner spacing top and bottom.
    pub fn padding_y<M>(self, v: impl IntoValue<f32, M>) -> Self {
        self.layout(v.into_value(), |s, v| {
            s.padding.top = v;
            s.padding.bottom = v;
        })
    }

    /// Space between children.
    pub fn gap<M>(self, v: impl IntoValue<f32, M>) -> Self {
        self.layout(v.into_value(), |s, v| s.gap = v)
    }

    /// Share of the parent's free main-axis space, when this node's size on
    /// that axis is `Fit` (the default). Same as `width(Length::Fill(v))` in
    /// a row or `height(...)` in a column, without knowing which.
    pub fn grow<M>(self, v: impl IntoValue<f32, M>) -> Self {
        self.layout(v.into_value(), |s, v| s.grow = v.max(0.0))
    }

    /// Cross-axis alignment of children (both axes in a [`stack`]).
    pub fn align<M>(self, v: impl IntoProp<Align, M>) -> Self {
        self.layout(v.into_prop(), |s, v| s.align = v)
    }

    /// Main-axis distribution of children.
    pub fn justify<M>(self, v: impl IntoProp<Justify, M>) -> Self {
        self.layout(v.into_prop(), |s, v| s.justify = v)
    }

    // Paint. Changing these redraws without layout.

    pub fn background<M>(self, v: impl IntoProp<Rgba, M>) -> Self {
        self.paint(v.into_prop(), |p, v| p.background = Some(v))
    }

    /// Corner radius.
    pub fn radius<M>(self, v: impl IntoValue<f32, M>) -> Self {
        self.paint(v.into_value(), |p, v| p.radius = v)
    }

    /// Border thickness, drawn inside the box.
    pub fn border_width<M>(self, v: impl IntoValue<f32, M>) -> Self {
        self.paint(v.into_value(), |p, v| p.border_width = v)
    }

    pub fn border_color<M>(self, v: impl IntoProp<Rgba, M>) -> Self {
        self.paint(v.into_prop(), |p, v| p.border_color = v)
    }

    /// Fixed border: shorthand for [`Element::border_width`] + [`Element::border_color`].
    pub fn border(self, width: impl Convert<f32>, color: Rgba) -> Self {
        self.border_width(width.convert()).border_color(color)
    }

    // Text. Only affect `text(..)` nodes.

    /// Font for this text. Without one, the thread's default font is used.
    pub fn font(self, font: &Font) -> Self {
        let font = font.clone();
        self.text_prop(Prop::Static(font), |t, f| t.font = Some(f))
    }

    /// Font size in logical pixels (default 14). A change relayouts.
    pub fn font_size<M>(self, v: impl IntoValue<f32, M>) -> Self {
        self.text_prop(v.into_value(), |t, v| t.size = v.max(1.0))
    }

    /// Text color (default white). A change only repaints.
    pub fn color<M>(self, v: impl IntoProp<Rgba, M>) -> Self {
        self.text_prop(v.into_prop(), |t, v| t.color = v)
    }

    // Transforms. Cheapest to animate: no layout, children follow.

    /// Opacity of this node and its children, `0.0..=1.0`.
    pub fn opacity<M>(self, v: impl IntoProp<f32, M>) -> Self {
        self.paint(v.into_prop(), |p, v| p.opacity = v.clamp(0.0, 1.0))
    }

    /// Horizontal offset after layout. Does not move siblings.
    pub fn translate_x<M>(self, v: impl IntoValue<f32, M>) -> Self {
        self.paint(v.into_value(), |p, v| p.translate.0 = v)
    }

    /// Vertical offset after layout. Does not move siblings.
    pub fn translate_y<M>(self, v: impl IntoValue<f32, M>) -> Self {
        self.paint(v.into_value(), |p, v| p.translate.1 = v)
    }

    // Input.

    /// Called on left click (press) inside this node, unless a child with
    /// its own handler took it.
    pub fn on_click(mut self, f: impl Fn() + 'static) -> Self {
        self.on_click = Some(Rc::new(f));
        self
    }

    /// Called with `true` when the pointer enters this node and `false` when
    /// it leaves. Entering a child keeps the parent hovered.
    pub fn on_hover(mut self, f: impl Fn(bool) + 'static) -> Self {
        self.on_hover = Some(Rc::new(f));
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
        let Self { style, is_text, binders, children, on_click, on_hover } = self;
        let content = if is_text { Content::Text(Text::default()) } else { Content::Box };
        let id = cx.with_tree(|t| t.create(style, content, on_click, on_hover)).expect("tree alive while building");
        for bind in binders {
            bind(cx, id);
        }
        let children: Vec<NodeId> = children.into_iter().map(|c| c.build_boxed(cx)).collect();
        if !children.is_empty() {
            cx.with_tree(|t| t.set_children(id, children));
        }
        id
    }
}
