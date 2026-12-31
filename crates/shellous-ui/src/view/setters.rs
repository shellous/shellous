//! `Element`'s builder methods.

use std::rc::Rc;

use shellous_image::Fit;
use shellous_text::Font;
use shellous_types::{CursorShape, KeyEvent, Rgba};

use super::{AnyView, Element, View};
use crate::anim::{Look, Transition};
use crate::bind::IntoBind;
use crate::style::{Align, AlignSelf, Corners, Insets, Justify, Length};
use crate::tree::{
    ClickEvent, DragEvent, MouseButton, PointerMove, PressEvent, ScrollEvent, Visible,
};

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
        /// Cross-axis alignment of children (both axes in a [`zstack`](crate::zstack)).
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

    setter!(
        /// Cursor shown while the pointer is over this node, or dragging from
        /// it. Children without one show this one.
        cursor: CursorShape
    );

    /// Called on left click (press + release inside this node without dragging), unless a child with
    /// its own handler took it.
    pub fn on_click(mut self, f: impl Fn() + 'static) -> Self {
        self.handlers.on_click = Some(Rc::new(move |e| {
            if e.pointer.button == MouseButton::Left {
                f();
                true
            } else {
                false
            }
        }));
        self
    }

    /// Return true to take the pointer to stop the callback func from being called on parents (if present).
    /// Called on any mouse button click (press + release inside this node without dragging), unless a child with
    /// its own handler took it.
    /// The count in `ClickEvent` is 2 for double clicks.
    pub fn on_button(mut self, f: impl Fn(&ClickEvent) -> bool + 'static) -> Self {
        self.handlers.on_click = Some(Rc::new(f));
        self
    }

    /// Return true to take the pointer: this node then gets the drag and release, even outside it.
    /// Called on any mouse button press inside this node, unless a child with
    /// its own handler took it.
    pub fn on_press(mut self, f: impl Fn(&PressEvent) -> bool + 'static) -> Self {
        self.handlers.on_press = Some(Rc::new(f));
        self
    }

    /// The button pressed on this node was released (or the grab ended), wherever the pointer is.
    /// Called on any mouse button release inside this node, unless a child with
    /// its own handler took it.
    pub fn on_release(mut self, f: impl Fn(&PressEvent) + 'static) -> Self {
        self.handlers.on_release = Some(Rc::new(f));
        self
    }

    /// Called while a button pressed on this node is held, wherever the pointer is.
    /// Starts after 3 px.
    pub fn on_drag(mut self, f: impl Fn(&DragEvent) + 'static) -> Self {
        self.handlers.on_drag = Some(Rc::new(f));
        self
    }

    /// Called when the mouse pointer is moved inside of this node.
    pub fn on_pointer_move(mut self, f: impl Fn(&PointerMove) + 'static) -> Self {
        self.handlers.on_pointer_move = Some(Rc::new(f));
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

    /// While `when` is true, the nearest [`scroll_y`](crate::scroll_y) (or [`scroll_x`](crate::scroll_x))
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
    /// [`show`](crate::show), [`each`](crate::each) or [`keyed`](crate::keyed), each new branch, item or value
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

    /// Leaves to `look` when removed by [`show`](crate::show), [`each`](crate::each) or [`keyed`](crate::keyed):
    /// it animates there with `transition`, then goes away. While leaving it
    /// takes no input and no room (its siblings move at once) and stays drawn
    /// where it was. With [`Element::enter`] on a [`keyed`](crate::keyed) text, a new text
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
