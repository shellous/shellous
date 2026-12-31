//! `Element`: the props it was given, its constructors, and building it
//! into a node.

use shellous_image::{Fit, Image};
use shellous_text::Font;
use shellous_types::{Corner, CursorShape, Rgba};

use super::{AnyView, BuildCx, View};
use crate::anim::{Look, Transition};
use crate::bind::{Bind, Convert, IntoBind};
use crate::style::{Align, AlignSelf, Corners, Direction, Insets, Justify, LayoutStyle, Length};
use crate::tree::{Content, Handlers, ImageContent, NodeId, Text, Tree, Viewport, slot};

/// The props an element was given. Boxed: one allocation per element at
/// build time, and builder calls move a pointer instead of the struct.
#[derive(Default)]
pub(super) struct Props {
    pub(super) cursor: Option<Bind<CursorShape>>,
    pub(super) width: Option<Bind<Length>>,
    pub(super) height: Option<Bind<Length>>,
    pub(super) padding: Option<Bind<Insets>>,
    pub(super) gap: Option<Bind<f32>>,
    pub(super) grow: Option<Bind<f32>>,
    pub(super) align: Option<Bind<Align>>,
    pub(super) align_self: Option<Bind<AlignSelf>>,
    pub(super) justify: Option<Bind<Justify>>,
    pub(super) background: Option<Bind<Rgba>>,
    pub(super) radius: Option<Bind<Corners>>,
    pub(super) border_width: Option<Bind<f32>>,
    pub(super) border_color: Option<Bind<Rgba>>,
    pub(super) opacity: Option<Bind<f32>>,
    pub(super) translate_x: Option<Bind<f32>>,
    pub(super) translate_y: Option<Bind<f32>>,
    pub(super) text: Option<Bind<String>>,
    pub(super) font: Option<Font>,
    pub(super) font_size: Option<Bind<f32>>,
    pub(super) fillet: Option<Corner>,
    pub(super) color: Option<Bind<Rgba>>,
    pub(super) image: Option<Bind<Option<Image>>>,
    pub(super) fit: Option<Bind<Fit>>,
    pub(super) clip: bool,
    pub(super) reveal: Option<Bind<bool>>,
    pub(super) enter: Option<(Look, Transition)>,
    pub(super) exit: Option<(Look, Transition)>,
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
    pub(super) style: LayoutStyle,
    pub(super) leaf: Leaf,
    pub(super) props: Box<Props>,
    pub(super) children: Vec<Box<dyn AnyView>>,
    pub(super) handlers: Handlers,
}

pub(super) fn element(direction: Direction) -> Element {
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

/// What kind of leaf an element is, if any.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Leaf {
    None,
    Text,
    Image,
    /// A scroll box ([`Scroll`](crate::Scroll)), scrolling `(x, y)`.
    Viewport(bool, bool),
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
            cursor,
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
        if let Some(bind) = cursor {
            cx.bind_plain(id, bind, Tree::set_cursor);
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
