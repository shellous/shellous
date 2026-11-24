use std::cell::RefCell;
use std::rc::Rc;

use shellous_gfx::{AtlasUpload, Quad};
use shellous_text::with_atlas;
use shellous_reactive::{Owner, Signal, create_root, signal};
use shellous_types::Size;

use crate::tree::{Damage, HoverHandler, NodeId, Tree, UiStats};
use crate::view::{BuildCx, View};

/// Linux input code of the left mouse button.
const BTN_LEFT: u32 = 0x110;

/// A mounted view: the node tree of one surface plus the reactive scope that
/// keeps its props up to date.
///
/// [`Ui::paint`] reads a revision signal, so calling it inside a reactive
/// observer (as `shellous::App` does) redraws the surface whenever a prop
/// changes, and only then. Dropping the `Ui` disposes its effects.
pub struct Ui {
    tree: Rc<RefCell<Tree>>,
    revision: Signal<u64>,
    owner: Option<Owner>,
    pointer: Option<(f32, f32)>,
    /// Hoverable nodes under the pointer, root first.
    hovered: Vec<NodeId>,
}

impl Ui {
    /// Builds `view` into a tree. Props are bound now: static ones are
    /// written once, reactive ones get an effect each.
    pub fn new(view: impl View) -> Self {
        let tree = Rc::new(RefCell::new(Tree::new()));
        let (revision, owner) = create_root(|| {
            let revision = signal(0u64);
            let mut cx = BuildCx::new(Rc::downgrade(&tree), revision);
            let root = view.build(&mut cx);
            tree.borrow_mut().set_root(root);
            revision
        });
        Self { tree, revision, owner: Some(owner), pointer: None, hovered: Vec::new() }
    }

    /// Updates layout and the display list for a `size` (logical) surface at
    /// `scale`, then calls `draw` with the quads (buffer pixels, back to
    /// front), what changed since the last call, and new glyph pixels to
    /// upload (if any).
    ///
    /// Upload the atlas even when `damage` is [`Damage::None`]: the atlas is
    /// shared by all surfaces, so another one may need those glyphs.
    ///
    /// Tracked: inside an observer, a later prop change notifies it.
    pub fn paint<R>(
        &mut self,
        size: Size,
        scale: f64,
        draw: impl FnOnce(&[Quad], &Damage, Option<AtlasUpload<'_>>) -> R,
    ) -> R {
        self.revision.get();
        let mut tree = self.tree.borrow_mut();
        let damage = tree.prepare(size, scale);
        with_atlas(|atlas| {
            let dirty = atlas.take_dirty();
            let upload = dirty.map(|dirty| AtlasUpload { size: atlas.size(), pixels: atlas.pixels(), dirty });
            draw(tree.quads(), &damage, upload)
        })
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
            let path = tree.hit_path(x, y);
            // The topmost node with a handler takes the click.
            path.iter().rev().find_map(|id| tree.node(*id)?.on_click.clone())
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
        let (hovered, calls) = {
            let tree = self.tree.borrow();
            let path = self.pointer.map(|(x, y)| tree.hit_path(x, y)).unwrap_or_default();
            let hovered: Vec<NodeId> =
                path.into_iter().filter(|id| tree.node(*id).is_some_and(|n| n.on_hover.is_some())).collect();

            let handler = |id: &NodeId| -> Option<HoverHandler> { tree.node(*id)?.on_hover.clone() };
            // Leaves first, deepest first; then enters, outermost first.
            let leaves = self.hovered.iter().rev().filter(|id| !hovered.contains(id));
            let enters = hovered.iter().filter(|id| !self.hovered.contains(id));
            let calls: Vec<(HoverHandler, bool)> = leaves
                .filter_map(|id| Some((handler(id)?, false)))
                .chain(enters.filter_map(|id| Some((handler(id)?, true))))
                .collect();
            (hovered, calls)
        };
        self.hovered = hovered;
        for (handler, entered) in calls {
            handler(entered);
        }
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
