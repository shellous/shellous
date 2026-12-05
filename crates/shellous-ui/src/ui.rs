use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::time::Instant;

use shellous_gfx::{AtlasUpload, Quad};
use shellous_reactive::{Owner, create_root};
use shellous_text::with_atlas;
use shellous_types::{KeyEvent, Rect, Size};

use crate::tree::{
    Damage, HoverHandler, KeyHandler, NodeId, ScrollEvent, ScrollWrite, Tree, UiStats, Visible,
    VisibleHandler,
};
use crate::view::{BuildCx, View};

/// Finger motion this recent (milliseconds) sets the speed of a fling.
const SWIPE_WINDOW_MS: u32 = 100;
/// Fingers that rested this long (milliseconds) before lifting do not fling.
const SWIPE_REST_MS: u32 = 50;

/// Recent finger scrolling on one scrolling node: `(time, dx, dy)`.
struct Swipe {
    node: NodeId,
    samples: VecDeque<(u32, f32, f32)>,
}

/// Linux input code of the left mouse button.
const BTN_LEFT: u32 = 0x110;

/// A mounted view: the retained node tree of one surface plus the reactive
/// scope that keeps its props up to date.
///
/// Prop changes write straight into the tree; the first change after a
/// frame calls the [`Ui::on_invalidate`] callback, which should schedule a
/// redraw. Dropping the `Ui` disposes everything the view created.
pub struct Ui {
    tree: Rc<RefCell<Tree>>,
    owner: Option<Owner>,
    pointer: Option<(f32, f32)>,
    /// Hoverable nodes under the pointer, root first.
    hovered: Vec<NodeId>,
    /// Reused hit-test buffer.
    path: Vec<NodeId>,
    /// Input region last returned by [`Ui::input_region_changed`], and the
    /// tree state it was computed for.
    input: Vec<Rect>,
    input_key: Option<u64>,
    /// Reused buffer for computing it.
    input_scratch: Vec<Rect>,
    /// Reused buffer for dispatching keys.
    key_handlers: Vec<KeyHandler>,
    /// Reused buffer for scroll offsets to write.
    scroll_writes: Vec<ScrollWrite>,
    /// Reused buffer for visibility changes to report.
    visible_calls: Vec<(VisibleHandler, Visible)>,
    /// Recent finger scrolling, for kinetic scrolling.
    swipe: Option<Swipe>,
}

impl Ui {
    /// Builds `view` into a tree. Plain props are written now; signals,
    /// memos and closures are bound.
    pub fn new(view: impl View) -> Self {
        let tree = Rc::new(RefCell::new(Tree::new()));
        let ((), owner) = create_root(|| {
            let mut cx = BuildCx::new(Rc::downgrade(&tree));
            let root = view.build(&mut cx);
            tree.borrow_mut().set_root(root);
        });
        Self {
            tree,
            owner: Some(owner),
            pointer: None,
            hovered: Vec::new(),
            path: Vec::new(),
            input: Vec::new(),
            input_key: None,
            input_scratch: Vec::new(),
            key_handlers: Vec::new(),
            scroll_writes: Vec::new(),
            visible_calls: Vec::new(),
            swipe: None,
        }
    }

    /// Called when the tree changes after being drawn (or when an animation
    /// starts): schedule a [`Ui::paint`]. Called at most once per frame.
    pub fn on_invalidate(&mut self, f: impl Fn() + 'static) {
        self.tree.borrow_mut().set_invalidate(Some(Rc::new(f)));
    }

    /// Updates layout and the display list for a `size` (logical) surface at
    /// `scale`, then calls `draw` with the quads (buffer pixels, back to
    /// front), what changed since the last call, and new glyph pixels to
    /// upload (if any).
    ///
    /// Upload the atlas even when `damage` is [`Damage::None`]: the atlas is
    /// shared by all surfaces, so another one may need those glyphs.
    ///
    /// Running animations advance to the current time first. While
    /// [`Ui::is_animating`] is true, paint again on the next frame.
    pub fn paint<R>(
        &mut self,
        size: Size,
        scale: f64,
        draw: impl FnOnce(&[Quad], Damage<'_>, Option<AtlasUpload<'_>>) -> R,
    ) -> R {
        self.paint_at(Instant::now(), size, scale, draw)
    }

    /// [`Ui::paint`] with an explicit clock, for tests and offscreen rendering.
    pub fn paint_at<R>(
        &mut self,
        now: Instant,
        size: Size,
        scale: f64,
        draw: impl FnOnce(&[Quad], Damage<'_>, Option<AtlasUpload<'_>>) -> R,
    ) -> R {
        let result = {
            let mut tree = self.tree.borrow_mut();
            let kind = tree.prepare(size, scale, now);
            let damage = tree.damage(kind);
            with_atlas(|atlas| {
                let dirty = atlas.take_dirty();
                let upload = dirty.map(|dirty| AtlasUpload {
                    size: atlas.size(),
                    pixels: atlas.pixels(),
                    dirty,
                });
                draw(tree.quads(), damage, upload)
            })
        };
        // Nodes that asked to be scrolled into view, now that layout knows
        // where they are. The offsets animate from the next frame on.
        self.write_scroll_offsets();
        // Visibility changed by this frame's layout or scrolling.
        let mut calls = std::mem::take(&mut self.visible_calls);
        self.tree.borrow_mut().take_visible_changes(&mut calls);
        for (handler, visible) in calls.drain(..) {
            handler(visible);
        }
        self.visible_calls = calls;
        result
    }

    /// The pointer's wheel or touchpad scrolled by `dx, dy` (see
    /// [`ScrollEvent`]) at `time` (milliseconds, the compositor's clock).
    /// Offered to the nodes under the pointer, deepest first: each one's
    /// [`on_scroll`](crate::Element::on_scroll) handler, then its own
    /// scrolling if it scrolls and can still move that way. Returns whether
    /// something took it.
    pub fn scroll(&mut self, dx: f64, dy: f64, wheel: bool, time: u32) -> bool {
        /// Who took a scroll.
        enum Taken {
            /// An `on_scroll` handler.
            Handler,
            /// This node, which scrolled its children.
            Scrolled(NodeId),
        }

        let Some((x, y)) = self.pointer else { return false };
        let event = ScrollEvent { dx: dx as f32, dy: dy as f32, wheel };
        self.tree.borrow().hit_path(x, y, &mut self.path);
        let path = std::mem::take(&mut self.path);
        let mut taken = None;
        for &id in path.iter().rev() {
            let handler = self.tree.borrow().node(id).and_then(|n| n.handlers.on_scroll.clone());
            // Called with the tree released: handlers write signals.
            if handler.is_some_and(|handler| handler(&event)) {
                taken = Some(Taken::Handler);
                break;
            }
            if self.tree.borrow_mut().scroll_by(id, &event) {
                taken = Some(Taken::Scrolled(id));
                break;
            }
        }
        self.path = path;
        self.write_scroll_offsets();

        // Remember recent finger motion on the node that scrolled, for a
        // fling when the fingers lift.
        let swiped = match taken {
            Some(Taken::Scrolled(id)) if !wheel => Some(id),
            _ => None,
        };
        match swiped {
            Some(id) => {
                let swipe =
                    self.swipe.get_or_insert_with(|| Swipe { node: id, samples: VecDeque::new() });
                if swipe.node != id {
                    *swipe = Swipe { node: id, samples: VecDeque::new() };
                }
                swipe.samples.push_back((time, event.dx, event.dy));
                while swipe
                    .samples
                    .front()
                    .is_some_and(|s| time.wrapping_sub(s.0) > SWIPE_WINDOW_MS)
                {
                    swipe.samples.pop_front();
                }
            }
            None => self.swipe = None,
        }
        taken.is_some()
    }

    /// The fingers left the touchpad at `time`. If they were moving, the
    /// node they scrolled keeps going at their speed and slows to a stop
    /// (kinetic scrolling). Returns whether it did.
    pub fn scroll_end(&mut self, time: u32) -> bool {
        let Some(swipe) = self.swipe.take() else { return false };
        let samples: Vec<_> = swipe
            .samples
            .into_iter()
            .filter(|s| time.wrapping_sub(s.0) <= SWIPE_WINDOW_MS)
            .collect();
        // Resting before lifting, or a single step: no speed to carry on.
        let (Some(first), Some(last)) = (samples.first(), samples.last()) else { return false };
        let span = last.0.wrapping_sub(first.0);
        if samples.len() < 2 || span == 0 || time.wrapping_sub(last.0) > SWIPE_REST_MS {
            return false;
        }
        // Distance covered after the first sample, over the time it took.
        let secs = span as f32 / 1000.0;
        let (dx, dy) = samples[1..].iter().fold((0.0, 0.0), |(x, y), s| (x + s.1, y + s.2));
        let flung = self.tree.borrow_mut().fling(swipe.node, dx / secs, dy / secs);
        self.write_scroll_offsets();
        flung
    }

    /// Writes the scroll offsets the tree asked for, with the tree released:
    /// the offsets' bindings update it.
    fn write_scroll_offsets(&mut self) {
        let mut writes = std::mem::take(&mut self.scroll_writes);
        self.tree.borrow_mut().take_scroll_writes(&mut writes);
        for (offset, value) in writes.drain(..) {
            if offset.is_alive() {
                offset.set(value);
            }
        }
        self.scroll_writes = writes;
    }

    /// True while an animation is in motion. Request another frame and paint
    /// again; once false, nothing changes until a prop does.
    pub fn is_animating(&self) -> bool {
        self.tree.borrow().is_animating()
    }

    /// True if the root paints an opaque, square background covering the
    /// surface, so the compositor can skip what is behind it.
    pub fn is_opaque(&self) -> bool {
        self.tree.borrow().root_opaque()
    }

    /// Re-checks hover after layout moved nodes under a still pointer. Call
    /// after painting, outside any tracking scope: hover handlers may run.
    pub fn refresh_hover(&mut self) {
        let moved = self.tree.borrow_mut().take_layout_moved();
        if moved && self.pointer.is_some() {
            self.update_hover();
        }
    }

    /// Pointer moved to `(x, y)` logical pixels: updates hover state.
    pub fn pointer_move(&mut self, x: f64, y: f64) {
        self.pointer = Some((x as f32, y as f32));
        self.update_hover();
    }

    /// Pointer left the surface.
    pub fn pointer_leave(&mut self) {
        self.pointer = None;
        self.update_hover();
    }

    /// A pointer button changed. Returns true if a click handler ran.
    pub fn pointer_button(&mut self, button: u32, pressed: bool) -> bool {
        if button != BTN_LEFT || !pressed {
            return false;
        }
        let Some((x, y)) = self.pointer else { return false };
        let handler = {
            let tree = self.tree.borrow();
            tree.hit_path(x, y, &mut self.path);
            // The topmost node with a handler takes the click.
            self.path.iter().rev().find_map(|id| tree.node(*id)?.handlers.on_click.clone())
        };
        // Called with the tree released: handlers write signals, which
        // update props.
        match handler {
            Some(handler) => {
                handler();
                true
            }
            None => false,
        }
    }

    /// A key event for this surface (it has keyboard focus). Offered to the
    /// view's [`on_key`](crate::Element::on_key) handlers, children before
    /// parents and later siblings first, until one returns true. Returns
    /// whether one did.
    pub fn key(&mut self, key: &KeyEvent) -> bool {
        let mut handlers = std::mem::take(&mut self.key_handlers);
        self.tree.borrow().key_handlers(&mut handlers);
        // Called with the tree released: handlers write signals.
        let handled = handlers.iter().any(|handler| handler(key));
        handlers.clear();
        self.key_handlers = handlers;
        handled
    }

    fn update_hover(&mut self) {
        let calls = {
            let tree = self.tree.borrow();
            match self.pointer {
                Some((x, y)) => tree.hit_path(x, y, &mut self.path),
                None => self.path.clear(),
            }
            self.path.retain(|id| tree.node(*id).is_some_and(|n| n.handlers.on_hover.is_some()));

            let handler =
                |id: &NodeId| -> Option<HoverHandler> { tree.node(*id)?.handlers.on_hover.clone() };
            // Leaves first, deepest first; then enters, outermost first.
            let leaves = self.hovered.iter().rev().filter(|id| !self.path.contains(id));
            let enters = self.path.iter().filter(|id| !self.hovered.contains(id));
            let calls: Vec<(HoverHandler, bool)> = leaves
                .filter_map(|id| Some((handler(id)?, false)))
                .chain(enters.filter_map(|id| Some((handler(id)?, true))))
                .collect();
            calls
        };
        std::mem::swap(&mut self.hovered, &mut self.path);
        for (handler, entered) in calls {
            handler(entered);
        }
    }

    /// Where the view paints or handles the pointer, in logical pixels: the
    /// input region to give the surface, so clicks on transparent parts go
    /// to whatever is below it. `None` when it has not changed since the
    /// last call (call after [`Ui::paint`]).
    ///
    /// Recomputed only after a frame that may have moved nodes or changed
    /// what paints (not after color or opacity changes), and then only
    /// reported if the rects differ.
    pub fn input_region_changed(&mut self) -> Option<&[Rect]> {
        let key = self.stats().input_changes;
        if self.input_key == Some(key) {
            return None;
        }
        // The first call always reports, even an empty region.
        let first = self.input_key.replace(key).is_none();
        self.tree.borrow().input_rects(&mut self.input_scratch);
        if !first && self.input_scratch == self.input {
            return None;
        }
        std::mem::swap(&mut self.input, &mut self.input_scratch);
        Some(&self.input)
    }

    pub fn stats(&self) -> UiStats {
        self.tree.borrow().stats()
    }

    #[cfg(test)]
    pub(crate) fn tree(&self) -> std::cell::Ref<'_, Tree> {
        self.tree.borrow()
    }
}

impl Drop for Ui {
    fn drop(&mut self) {
        if let Some(owner) = self.owner.take() {
            owner.dispose();
        }
    }
}
