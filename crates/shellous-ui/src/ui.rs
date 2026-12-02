use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

use shellous_gfx::{AtlasUpload, Quad};
use shellous_reactive::{Owner, create_root};
use shellous_text::with_atlas;
use shellous_types::{Rect, Size};

use crate::tree::{Damage, HoverHandler, NodeId, Tree, UiStats};
use crate::view::{BuildCx, View};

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
    input_key: Option<(u64, u64, u64)>,
    /// Reused buffer for computing it.
    input_scratch: Vec<Rect>,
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
        let mut tree = self.tree.borrow_mut();
        let kind = tree.prepare(size, scale, now);
        let damage = tree.damage(kind);
        with_atlas(|atlas| {
            let dirty = atlas.take_dirty();
            let upload = dirty.map(|dirty| AtlasUpload { size: atlas.size(), pixels: atlas.pixels(), dirty });
            draw(tree.quads(), damage, upload)
        })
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
            self.path.iter().rev().find_map(|id| tree.node(*id)?.on_click.clone())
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

    fn update_hover(&mut self) {
        let calls = {
            let tree = self.tree.borrow();
            match self.pointer {
                Some((x, y)) => tree.hit_path(x, y, &mut self.path),
                None => self.path.clear(),
            }
            self.path.retain(|id| tree.node(*id).is_some_and(|n| n.on_hover.is_some()));

            let handler = |id: &NodeId| -> Option<HoverHandler> { tree.node(*id)?.on_hover.clone() };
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
    /// Recomputed only after a layout, rebuild or paint patch, and then only
    /// reported if the rects differ.
    pub fn input_region_changed(&mut self) -> Option<&[Rect]> {
        let stats = self.stats();
        let key = (stats.layouts, stats.rebuilds, stats.patches);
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
