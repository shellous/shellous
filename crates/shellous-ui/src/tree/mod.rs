//! The retained node tree of one surface.
//!
//! Work per frame depends on what changed:
//! - nothing: no work, and the surface is not redrawn at all;
//! - paint props of some nodes: those nodes' quads are rewritten in place in
//!   the kept display list (their children too, if opacity or translate
//!   changed);
//! - layout props, structure, scale: the changed node and its ancestors are
//!   re-measured, arrange walks down only where frames changed, and the
//!   display list is rebuilt in one pass.
//!
//! Damage falls out of the display list: each node remembers a hash and
//! bounding box of what it drew last frame, and only nodes whose output
//! changed (or that were removed) are damaged.
//!
//! Steady-state frames allocate nothing: layout, painting and damage reuse
//! buffers kept on the tree.

mod animate; // enter/exit looks, stepping animated props
mod damage; // which buffer regions changed
mod edges; // `Edges`: float rects by their edges (paint, clip, damage)
mod frame; // `Tree::prepare`: one frame, start to finish
mod input; // hit testing, input region, key handlers
mod measure; // layout: measure and arrange
mod node; // what a node holds
mod paint; // nodes to quads
mod props; // prop setters
mod scroll; // viewports: wheel, fling, scroll-to, reveal
pub(crate) mod slot; // the animatable props
mod visible; // `on_visible` reporting

use std::borrow::Cow;
use std::rc::Rc;

use shellous_gfx::Quad;
use shellous_types::{Rect, Size};
use slotmap::SlotMap;

pub(crate) use animate::apply;
pub use damage::Damage;
pub(crate) use damage::DamageKind;
use edges::Edges;
pub use node::{
    ClickEvent, DragEvent, MouseButton, NodeId, PointerEvent, PointerMove, PressEvent, ScrollEvent,
    Visible,
};
pub(crate) use node::{
    Content, Handlers, HoverHandler, ImageContent, KeyHandler, Node, Paint, Text, VisibleHandler,
};
use node::{Drawn, FitGlide, PaintCtx, ROOT_CTX};
pub(crate) use scroll::{Axis, ScrollTo, Viewport};
pub(crate) use slot::Slot;

use crate::anim::Running;
use crate::layout::{Bounds, Child};
use crate::style::LayoutStyle;

/// Counters for profiling and tests.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UiStats {
    /// Layout passes run.
    pub layouts: u64,
    /// Nodes measured (cache misses), all passes.
    pub measured: u64,
    /// Nodes whose children were placed, all passes.
    pub arranged: u64,
    /// Full display list rebuilds.
    pub rebuilds: u64,
    /// Frames that only patched some nodes' quads in place.
    pub patches: u64,
    /// Times the tree went from clean to dirty and asked for a redraw.
    pub invalidations: u64,
    /// Frames after which where the view takes input may have changed:
    /// layouts, rebuilds, and patches that moved nodes or changed whether
    /// they paint. Color and opacity changes do not count.
    pub input_changes: u64,
    /// Quads in the current display list.
    pub quads: usize,
}

pub(crate) struct Tree {
    nodes: SlotMap<NodeId, Node>,
    root: Option<NodeId>,
    layout_dirty: bool,
    /// The display list must be rebuilt (structure, layout, scale changed).
    rebuild: bool,
    /// Nodes whose paint changed, for in-place patching.
    patch: Vec<NodeId>,
    /// Bounding boxes of removed nodes, still to be damaged.
    removed: Vec<Edges>,
    viewport: Size,
    scale: f64,
    quads: Vec<Quad>,
    stats: UiStats,
    /// Atlas generation the current quads' UVs refer to.
    atlas_generation: u64,
    /// Props in motion, stepped once per frame.
    running: Vec<Running>,
    /// Removed nodes animating out (see [`Tree::remove`]).
    leaving: Vec<NodeId>,
    /// Called when the tree goes from clean to dirty: schedule a redraw.
    invalidate: Option<Rc<dyn Fn()>>,
    /// Inside `prepare`: changes made here are drawn by this same frame.
    preparing: bool,
    /// Nodes that just asked to be scrolled into view.
    reveal_pending: Vec<NodeId>,
    /// Scroll requests from handles, applied after the next layout.
    scroll_pending: Vec<(NodeId, ScrollTo)>,
    /// Nodes whose [`Visible`] changed in the last paint.
    visible_changes: Vec<NodeId>,
    /// Nodes may have moved (layout, translate, scroll) since the last
    /// `take_layout_moved`.
    layout_moved: bool,
    /// A paint change since the last frame affects where the view takes
    /// input (see [`input_props`](input::input_props)).
    input_dirty: bool,
    // Reused buffers, so steady-state frames do not allocate.
    scratch_ids: Vec<NodeId>,
    scratch_children: Vec<Child>,
    scratch_frames: Vec<Bounds>,
    patch_quads: Vec<Quad>,
    damage: Vec<Rect>,
}

impl Tree {
    pub(crate) fn new() -> Self {
        Self {
            nodes: SlotMap::with_key(),
            root: None,
            layout_dirty: true,
            rebuild: true,
            patch: Vec::new(),
            removed: Vec::new(),
            viewport: Size::ZERO,
            scale: 1.0,
            quads: Vec::new(),
            stats: UiStats::default(),
            atlas_generation: 0,
            running: Vec::new(),
            leaving: Vec::new(),
            invalidate: None,
            preparing: false,
            layout_moved: false,
            input_dirty: false,
            reveal_pending: Vec::new(),
            scroll_pending: Vec::new(),
            visible_changes: Vec::new(),
            scratch_ids: Vec::new(),
            scratch_children: Vec::new(),
            scratch_frames: Vec::new(),
            patch_quads: Vec::new(),
            damage: Vec::new(),
        }
    }

    pub(crate) fn set_invalidate(&mut self, f: Option<Rc<dyn Fn()>>) {
        self.invalidate = f;
    }

    fn is_clean(&self) -> bool {
        !self.layout_dirty
            && !self.rebuild
            && self.patch.is_empty()
            && self.removed.is_empty()
            && self.reveal_pending.is_empty()
            && self.scroll_pending.is_empty()
    }

    /// Asks for a redraw if this change made a clean tree dirty. Changes
    /// made while preparing a frame are drawn by that frame.
    fn wake(&mut self, was_clean: bool) {
        if was_clean && !self.preparing {
            self.stats.invalidations += 1;
            if let Some(invalidate) = &self.invalidate {
                invalidate();
            }
        }
    }

    pub(crate) fn create(
        &mut self,
        style: LayoutStyle,
        content: Content,
        handlers: Handlers,
    ) -> NodeId {
        self.nodes.insert(Node {
            parent: None,
            children: Vec::new(),
            style,
            content,
            paint: Paint::default(),
            cursor: None,
            measured: None,
            arrange_dirty: true,
            frame: Bounds::default(),
            visual: Bounds::default(),
            drawn: None,
            range: (0, 0),
            ctx: ROOT_CTX,
            queued: false,
            ready: false,
            handlers,
            reveal: false,
            visible: None,
            fit_glide: [None; 2],
            exit: None,
            leaving: false,
        })
    }

    /// Replaces `parent`'s children. Nodes dropped from the list stay in the
    /// tree; remove them with [`Tree::remove`].
    pub(crate) fn set_children(&mut self, parent: NodeId, children: &[NodeId]) {
        let was_clean = self.is_clean();
        for child in children {
            if let Some(c) = self.nodes.get_mut(*child) {
                c.parent = Some(parent);
            }
        }
        let Some(node) = self.nodes.get(parent) else { return };
        // Children animating out stay, at the place they had, until done.
        let leaving = |c: &NodeId| self.nodes.get(*c).is_some_and(|n| n.leaving);
        let next = if node.children.iter().any(leaving) {
            let mut next = children.to_vec();
            for (i, c) in node.children.iter().enumerate().filter(|(_, c)| leaving(c)) {
                next.insert(i.min(next.len()), *c);
            }
            Cow::Owned(next)
        } else {
            Cow::Borrowed(children)
        };
        if node.children == *next {
            return;
        }
        let node = &mut self.nodes[parent];
        node.children.clear();
        node.children.extend_from_slice(&next);
        self.mark_layout(parent);
        self.rebuild = true;
        self.wake(was_clean);
    }

    /// Removes `id` and its subtree. What they drew is damaged.
    ///
    /// A node with an [`exit`](crate::Element::exit) look that is on screen
    /// leaves first: it stops taking input and room in the layout (its
    /// siblings move at once), stays drawn where it was, and animates to the
    /// look; then it is removed. Its reactive scope is already gone, so it
    /// keeps the values it had.
    pub(crate) fn remove(&mut self, id: NodeId) {
        if !self.start_exit(id) {
            self.remove_now(id);
        }
    }
    pub(crate) fn set_root(&mut self, root: NodeId) {
        self.root = Some(root);
        self.layout_dirty = true;
        self.rebuild = true;
    }

    /// `id` changed size or content: it and its ancestors must be measured
    /// again and place their children again. Siblings keep their caches.
    fn mark_layout(&mut self, id: NodeId) {
        self.layout_dirty = true;
        let mut next = Some(id);
        while let Some(id) = next {
            let Some(node) = self.nodes.get_mut(id) else { break };
            node.measured = None;
            node.arrange_dirty = true;
            next = node.parent;
        }
    }

    fn queue_patch(&mut self, id: NodeId) {
        if let Some(node) = self.nodes.get_mut(id)
            && !node.queued
        {
            node.queued = true;
            self.patch.push(id);
        }
    }
    /// True once if a layout pass ran since the last call: nodes may have
    /// moved under a still pointer.
    pub(crate) fn take_layout_moved(&mut self) -> bool {
        std::mem::take(&mut self.layout_moved)
    }

    /// The root paints an opaque, square, untransformed background: the
    /// compositor can skip what is behind the surface.
    pub(crate) fn root_opaque(&self) -> bool {
        let Some(root) = self.root.and_then(|r| self.nodes.get(r)) else { return false };
        let p = &root.paint;
        p.background.is_some_and(|c| c.a >= 1.0)
            && p.radius.is_square()
            && p.fillet.is_none()
            && p.opacity >= 1.0
            && p.translate == (0.0, 0.0)
    }

    pub(crate) fn stats(&self) -> UiStats {
        self.stats
    }

    pub(crate) fn quads(&self) -> &[Quad] {
        &self.quads
    }

    pub(crate) fn damage(&self, kind: DamageKind) -> Damage<'_> {
        match kind {
            DamageKind::None => Damage::None,
            DamageKind::Partial => Damage::Partial(&self.damage),
            DamageKind::Full => Damage::Full,
        }
    }
    pub(crate) fn node(&self, id: NodeId) -> Option<&Node> {
        self.nodes.get(id)
    }

    /// The vertical offset the first viewport is going to.
    #[cfg(test)]
    pub(crate) fn scroll_target(&self) -> f32 {
        let target = |n: &Node| match &n.content {
            Content::Viewport(v) => Some(v.target.1),
            _ => None,
        };
        self.nodes.values().find_map(target).unwrap_or(0.0)
    }

    #[cfg(test)]
    pub(crate) fn contains(&self, id: NodeId) -> bool {
        self.nodes.contains_key(id)
    }

    #[cfg(test)]
    pub(crate) fn children(&self, id: NodeId) -> Vec<NodeId> {
        self.nodes.get(id).map(|n| n.children.clone()).unwrap_or_default()
    }

    #[cfg(test)]
    pub(crate) fn root(&self) -> Option<NodeId> {
        self.root
    }
}
