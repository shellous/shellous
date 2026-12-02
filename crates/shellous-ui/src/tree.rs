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

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use shellous_gfx::Quad;
use shellous_text::{Font, TextLayout, default_font, with_atlas};
use shellous_types::{Corner, Rect, Rgba, Size};
use slotmap::{SlotMap, new_key_type};

use crate::anim::{Interpolate, Running, Transition, Vec4};
use crate::layout::{Bounds, Child, content_size, place_children_into};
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
    layout: Option<TextLayout>,
}

impl Default for Text {
    fn default() -> Self {
        Self { content: String::new(), font: None, size: 14.0, color: Rgba::WHITE, layout: None }
    }
}

pub(crate) enum Content {
    Box,
    Text(Text),
    /// No box of its own: layout and painting treat its children as
    /// children of its parent. Holds the dynamic part of `show`/`each`.
    Fragment,
}

pub(crate) type ClickHandler = Rc<dyn Fn()>;
pub(crate) type HoverHandler = Rc<dyn Fn(bool)>;

/// What a node drew last frame, to detect changes.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Drawn {
    hash: u64,
    /// Union of the node's quads, buffer pixels.
    bbox: [f32; 4],
}

/// What a node inherits from its ancestors when painted.
#[derive(Debug, Clone, Copy, PartialEq)]
struct PaintCtx {
    /// The parent's layout position, absolute logical pixels.
    origin: (f32, f32),
    /// Accumulated translate of the ancestors.
    offset: (f32, f32),
    /// Accumulated opacity of the ancestors.
    opacity: f32,
}

const ROOT_CTX: PaintCtx = PaintCtx { origin: (0.0, 0.0), offset: (0.0, 0.0), opacity: 1.0 };

pub(crate) struct Node {
    parent: Option<NodeId>,
    children: Vec<NodeId>,
    style: LayoutStyle,
    content: Content,
    paint: Paint,
    /// Content size (padding included). `None`: needs measuring.
    measured: Option<(f32, f32)>,
    /// Children must be placed again even if this node's frame is unchanged.
    arrange_dirty: bool,
    /// Position from layout, relative to the parent's top-left corner.
    frame: Bounds,
    /// `frame` plus transforms: where it is drawn and hit.
    visual: Bounds,
    drawn: Option<Drawn>,
    /// This node's own quads in the display list: start and count.
    range: (usize, usize),
    /// Context it was painted with, for in-place patches.
    ctx: PaintCtx,
    /// Waiting in the patch list.
    queued: bool,
    /// Painted at least once. Until then animated props apply instantly,
    /// so a freshly built view does not animate in from defaults.
    ready: bool,
    pub(crate) on_click: Option<ClickHandler>,
    pub(crate) on_hover: Option<HoverHandler>,
}

/// What changed on screen since the last frame, in buffer pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Damage<'a> {
    /// Nothing visible changed: presenting can be skipped.
    None,
    /// Only these regions changed.
    Partial(&'a [Rect]),
    /// Everything changed (first frame, resize, or large changes).
    Full,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DamageKind {
    None,
    Partial,
    Full,
}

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
    /// Quads in the current display list.
    pub quads: usize,
}

/// Above this many damage rects they are merged into one.
const MAX_DAMAGE_RECTS: usize = 8;

static WARNED_NO_FONT: AtomicBool = AtomicBool::new(false);

pub(crate) struct Tree {
    nodes: SlotMap<NodeId, Node>,
    root: Option<NodeId>,
    layout_dirty: bool,
    /// The display list must be rebuilt (structure, layout, scale changed).
    rebuild: bool,
    /// Nodes whose paint changed, for in-place patching.
    patch: Vec<NodeId>,
    /// Bounding boxes of removed nodes, still to be damaged.
    removed: Vec<[f32; 4]>,
    viewport: Size,
    scale: f64,
    quads: Vec<Quad>,
    stats: UiStats,
    /// Atlas generation the current quads' UVs refer to.
    atlas_generation: u64,
    /// Props in motion, stepped once per frame.
    running: Vec<Running>,
    /// Called when the tree goes from clean to dirty: schedule a redraw.
    invalidate: Option<Rc<dyn Fn()>>,
    /// Inside `prepare`: changes made here are drawn by this same frame.
    preparing: bool,
    /// A layout pass ran since the last `take_layout_moved`.
    layout_moved: bool,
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
            invalidate: None,
            preparing: false,
            layout_moved: false,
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
        !self.layout_dirty && !self.rebuild && self.patch.is_empty() && self.removed.is_empty()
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
        on_click: Option<ClickHandler>,
        on_hover: Option<HoverHandler>,
    ) -> NodeId {
        self.nodes.insert(Node {
            parent: None,
            children: Vec::new(),
            style,
            content,
            paint: Paint::default(),
            measured: None,
            arrange_dirty: true,
            frame: Bounds::default(),
            visual: Bounds::default(),
            drawn: None,
            range: (0, 0),
            ctx: ROOT_CTX,
            queued: false,
            ready: false,
            on_click,
            on_hover,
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
        let Some(node) = self.nodes.get_mut(parent) else { return };
        if node.children == children {
            return;
        }
        node.children.clear();
        node.children.extend_from_slice(children);
        self.mark_layout(parent);
        self.rebuild = true;
        self.wake(was_clean);
    }

    /// Removes `id` and its subtree. What they drew is damaged.
    pub(crate) fn remove(&mut self, id: NodeId) {
        let was_clean = self.is_clean();
        if let Some(parent) = self.nodes.get(id).and_then(|n| n.parent) {
            if let Some(p) = self.nodes.get_mut(parent) {
                p.children.retain(|c| *c != id);
            }
            self.mark_layout(parent);
        }
        let mut stack = std::mem::take(&mut self.scratch_ids);
        let base = stack.len();
        stack.push(id);
        while stack.len() > base {
            let Some(n) = stack.pop() else { break };
            if let Some(node) = self.nodes.remove(n) {
                if let Some(drawn) = node.drawn {
                    self.removed.push(drawn.bbox);
                }
                stack.extend(node.children);
            }
        }
        self.scratch_ids = stack;
        let nodes = &self.nodes;
        self.running.retain(|r| nodes.contains_key(r.node));
        self.patch.retain(|p| nodes.contains_key(*p));
        self.rebuild = true;
        self.wake(was_clean);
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

    /// Edits a node's layout props. Returns true if they changed.
    pub(crate) fn update_layout(&mut self, id: NodeId, edit: impl FnOnce(&mut LayoutStyle)) -> bool {
        let was_clean = self.is_clean();
        let Some(node) = self.nodes.get_mut(id) else { return false };
        let mut style = node.style;
        edit(&mut style);
        if style == node.style {
            return false;
        }
        node.style = style;
        self.mark_layout(id);
        self.wake(was_clean);
        true
    }

    /// Edits a node's paint props. Returns true if they changed.
    pub(crate) fn update_paint(&mut self, id: NodeId, edit: impl FnOnce(&mut Paint)) -> bool {
        let was_clean = self.is_clean();
        let Some(node) = self.nodes.get_mut(id) else { return false };
        let mut paint = node.paint.clone();
        edit(&mut paint);
        if paint == node.paint {
            return false;
        }
        node.paint = paint;
        self.queue_patch(id);
        self.wake(was_clean);
        true
    }

    fn text_mut(&mut self, id: NodeId) -> Option<&mut Text> {
        match self.nodes.get_mut(id).map(|n| &mut n.content) {
            Some(Content::Text(text)) => Some(text),
            _ => None,
        }
    }

    /// Changes what a text node shows. Relayouts it if it changed.
    pub(crate) fn set_text(&mut self, id: NodeId, content: String) -> bool {
        self.edit_text_shape(id, |t| {
            let changed = t.content != content;
            t.content = content;
            changed
        })
    }

    pub(crate) fn set_font(&mut self, id: NodeId, font: Font) -> bool {
        self.edit_text_shape(id, |t| {
            let changed = t.font.as_ref() != Some(&font);
            t.font = Some(font);
            changed
        })
    }

    pub(crate) fn set_font_size(&mut self, id: NodeId, size: f32) -> bool {
        self.edit_text_shape(id, |t| {
            let changed = t.size != size;
            t.size = size;
            changed
        })
    }

    /// Applies an edit that changes a text's glyphs; `edit` reports whether
    /// it changed anything. Compared in place: nothing is cloned.
    fn edit_text_shape(&mut self, id: NodeId, edit: impl FnOnce(&mut Text) -> bool) -> bool {
        let was_clean = self.is_clean();
        let Some(text) = self.text_mut(id) else { return false };
        if !edit(text) {
            return false;
        }
        text.layout = None;
        self.mark_layout(id);
        self.wake(was_clean);
        true
    }

    /// Text color: repaints only.
    pub(crate) fn set_text_color(&mut self, id: NodeId, color: Rgba) -> bool {
        let was_clean = self.is_clean();
        let Some(text) = self.text_mut(id) else { return false };
        if text.color == color {
            return false;
        }
        text.color = color;
        self.queue_patch(id);
        self.wake(was_clean);
        true
    }

    /// Moves an animatable prop toward `target`. With a transition, and the
    /// node already on screen, it animates (or retargets the running
    /// animation); otherwise it applies at once. Returns true if anything
    /// changed.
    pub(crate) fn animate_to<S: Slot>(&mut self, id: NodeId, target: S::T, transition: Option<Transition>) -> bool {
        let Some(node) = self.nodes.get(id) else { return false };
        let ends = transition.filter(|_| node.ready).and_then(|t| Some((t, animation_ends::<S>(node, target)?)));
        let running = self.running.iter().position(|r| r.node == id && r.key == S::KEY);

        match (ends, running) {
            (Some((transition, (_, to))), Some(i)) => {
                if self.running[i].to == to {
                    return false;
                }
                self.running[i].retarget(to, transition);
                true
            }
            (Some((transition, (from, to))), None) => {
                if from == to {
                    return false;
                }
                let was_clean = self.is_clean();
                let starting = self.running.is_empty();
                self.running.push(Running::new(id, S::KEY, apply::<S>, S::EPSILON, (from, to), transition));
                // Frames are driven by `is_animating`; the first one needs a wake-up.
                if starting {
                    self.wake(was_clean);
                }
                true
            }
            (None, running) => {
                // An instant change cancels motion toward an older target.
                if let Some(i) = running {
                    self.running.swap_remove(i);
                }
                S::set(self, id, target)
            }
        }
    }

    /// Advances every running animation to `now`, dropping finished ones.
    fn step_animations(&mut self, now: Instant) {
        if self.running.is_empty() {
            return;
        }
        let mut running = std::mem::take(&mut self.running);
        running.retain_mut(|r| {
            let (v, done) = r.step(now);
            let alive = self.nodes.contains_key(r.node);
            (r.apply)(self, r.node, v);
            alive && !done
        });
        // Writes made by `apply` never start animations.
        self.running = running;
    }

    /// True while an animation is in motion: the surface needs more frames.
    pub(crate) fn is_animating(&self) -> bool {
        !self.running.is_empty()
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

    /// Steps animations to `now`, brings layout and the display list up to
    /// date for a surface of `viewport` logical pixels at `scale`, and
    /// reports what changed (read it with [`Tree::damage`]).
    pub(crate) fn prepare(&mut self, viewport: Size, scale: f64, now: Instant) -> DamageKind {
        let Some(root) = self.root else { return DamageKind::None };
        self.preparing = true;
        self.step_animations(now);

        let rescaled = scale != self.scale;
        let resized = rescaled || viewport != self.viewport;
        if rescaled {
            // Text is laid out at buffer pixels: every measurement may shift.
            for node in self.nodes.values_mut() {
                node.measured = None;
                node.arrange_dirty = true;
                if let Content::Text(text) = &mut node.content {
                    text.layout = None;
                }
            }
        }
        self.viewport = viewport;
        self.scale = scale;
        if resized {
            self.layout_dirty = true;
        }
        if with_atlas(|a| a.generation()) != self.atlas_generation {
            // Glyph UVs from before an atlas reset are stale.
            self.rebuild = true;
        }

        if self.layout_dirty {
            self.layout_dirty = false;
            self.rebuild = true;
            self.layout_moved = true;
            self.stats.layouts += 1;
            self.arrange(root, Bounds::new(0.0, 0.0, viewport.width as f32, viewport.height as f32));
        }

        self.damage.clear();
        let mut atlas_reset = false;
        if !self.rebuild && !self.patch.is_empty() {
            self.stats.patches += 1;
            let patch = std::mem::take(&mut self.patch);
            for &id in &patch {
                if self.nodes.get(id).is_some_and(|n| n.queued) && !self.patch_node(id) {
                    self.rebuild = true; // quad count changed or atlas filled up
                    break;
                }
            }
            self.patch = patch;
        }
        for i in 0..self.patch.len() {
            let id = self.patch[i];
            if let Some(n) = self.nodes.get_mut(id) {
                n.queued = false;
            }
        }
        self.patch.clear();
        if self.rebuild {
            self.rebuild = false;
            self.stats.rebuilds += 1;
            self.damage.clear();
            atlas_reset = self.rebuild_display_list(root);
        }
        let viewport_px = buffer_size(viewport, scale);
        for i in 0..self.removed.len() {
            add_damage(&mut self.damage, viewport_px, Some(self.removed[i]));
        }
        self.removed.clear();
        self.atlas_generation = with_atlas(|a| a.generation());
        self.stats.quads = self.quads.len();
        self.preparing = false;

        if resized || atlas_reset { DamageKind::Full } else { finish_damage(&mut self.damage, viewport_px) }
    }

    /// Rebuilds the whole display list. Returns true if the glyph atlas had
    /// to be reset (everything must be redrawn).
    fn rebuild_display_list(&mut self, root: NodeId) -> bool {
        let viewport_px = buffer_size(self.viewport, self.scale);
        let mut atlas_reset = false;
        // A second pass only if the glyph atlas filled up mid-paint.
        for _ in 0..2 {
            self.quads.clear();
            let mut atlas_full = false;
            let mut painter = Painter {
                nodes: &mut self.nodes,
                quads: &mut self.quads,
                scale: self.scale as f32,
                damage: &mut self.damage,
                viewport_px,
                atlas_full: &mut atlas_full,
            };
            painter.paint(root, ROOT_CTX);
            if !atlas_full {
                break;
            }
            with_atlas(|a| a.reset());
            atlas_reset = true;
        }
        atlas_reset
    }

    /// Rewrites `id`'s quads in place, and its children's if what they
    /// inherit changed. Returns false if that is not possible (quad count
    /// changed, atlas full): the caller rebuilds instead.
    fn patch_node(&mut self, id: NodeId) -> bool {
        let Some(ctx) = self.nodes.get(id).map(|n| n.ctx) else { return true };
        self.patch_subtree(id, ctx)
    }

    fn patch_subtree(&mut self, id: NodeId, ctx: PaintCtx) -> bool {
        let scale = self.scale as f32;
        let viewport_px = buffer_size(self.viewport, self.scale);
        let Some(node) = self.nodes.get(id) else { return true };

        let mut out = std::mem::take(&mut self.patch_quads);
        out.clear();
        let mut atlas_full = false;
        let visual = emit(node, ctx, scale, &mut out, &mut atlas_full);
        let (start, len) = node.range;
        let fits = !atlas_full && out.len() == len && start + len <= self.quads.len();
        if fits {
            self.quads[start..start + len].copy_from_slice(&out);
        }
        self.patch_quads = out;
        if !fits {
            return false;
        }

        let drawn = summarize(&self.quads[start..start + len]);
        let node = &mut self.nodes[id];
        node.visual = visual;
        node.ctx = ctx;
        node.ready = true;
        if drawn != node.drawn {
            add_damage(&mut self.damage, viewport_px, node.drawn.map(|d| d.bbox));
            add_damage(&mut self.damage, viewport_px, drawn.map(|d| d.bbox));
            node.drawn = drawn;
        }

        let child_ctx = child_ctx(node, ctx);
        for i in 0..self.nodes[id].children.len() {
            let child = self.nodes[id].children[i];
            if self.nodes[child].ctx != child_ctx && !self.patch_subtree(child, child_ctx) {
                return false;
            }
        }
        true
    }

    /// Appends the layout children of `id` to `scratch_ids`: its children,
    /// with fragments replaced by their own layout children.
    fn push_layout_children(&mut self, id: NodeId) {
        for i in 0..self.nodes.get(id).map_or(0, |n| n.children.len()) {
            let child = self.nodes[id].children[i];
            if matches!(self.nodes[child].content, Content::Fragment) {
                self.push_layout_children(child);
            } else {
                self.scratch_ids.push(child);
            }
        }
    }

    /// Content size of `id`, from cache when nothing below it changed.
    fn measure(&mut self, id: NodeId) -> (f32, f32) {
        let Some(node) = self.nodes.get(id) else { return (0.0, 0.0) };
        if let Some(size) = node.measured {
            return size;
        }
        self.stats.measured += 1;

        let style = node.style;
        let size = if matches!(node.content, Content::Text(_)) {
            let (w, h) = self.text_size(id);
            let (pw, ph) = content_size(&style, &[]);
            (w + pw, h + ph)
        } else {
            let (ids_base, child_base) = (self.scratch_ids.len(), self.scratch_children.len());
            self.push_child_specs(id);
            let size = content_size(&style, &self.scratch_children[child_base..]);
            self.scratch_children.truncate(child_base);
            self.scratch_ids.truncate(ids_base);
            size
        };
        if let Some(node) = self.nodes.get_mut(id) {
            node.measured = Some(size);
        }
        size
    }

    /// Pushes `id`'s layout children to `scratch_ids` and their layout
    /// inputs to `scratch_children`, measuring as needed. Nested calls use
    /// the space after these and truncate back, so the buffers act as stacks.
    fn push_child_specs(&mut self, id: NodeId) {
        let ids_base = self.scratch_ids.len();
        self.push_layout_children(id);
        let ids_end = self.scratch_ids.len();
        for i in ids_base..ids_end {
            let child = self.scratch_ids[i];
            let measured = self.measure(child);
            let style = self.nodes[child].style;
            self.scratch_children.push(Child {
                width: style.width,
                height: style.height,
                grow: style.grow,
                align_self: style.align_self,
                measured,
            });
        }
    }

    /// Lays out a text node if needed and returns its logical size.
    fn text_size(&mut self, id: NodeId) -> (f32, f32) {
        let scale = self.scale as f32;
        let Some(Content::Text(text)) = self.nodes.get_mut(id).map(|n| &mut n.content) else { return (0.0, 0.0) };
        if text.layout.is_none() {
            let Some(font) = text.font.clone().or_else(default_font) else {
                if !WARNED_NO_FONT.swap(true, Ordering::Relaxed) {
                    tracing::warn!("text has no font: set one with .font() or shellous_text::set_default_font");
                }
                return (0.0, 0.0);
            };
            text.layout = Some(TextLayout::new(&text.content, &font, text.size, scale));
        }
        text.layout.as_ref().map_or((0.0, 0.0), |l| (l.width(), l.height()))
    }

    /// Places `id` at `frame` (relative to its parent) and its children
    /// inside it. Skips the whole subtree when the frame is unchanged and
    /// nothing inside changed.
    fn arrange(&mut self, id: NodeId, frame: Bounds) {
        let Some(node) = self.nodes.get_mut(id) else { return };
        if node.frame == frame && !node.arrange_dirty {
            return;
        }
        node.frame = frame;
        node.arrange_dirty = false;
        self.stats.arranged += 1;
        if node.children.is_empty() {
            return;
        }
        let style = node.style;
        self.place_fragments(id, frame.w, frame.h);

        let (ids_base, child_base, frames_base) =
            (self.scratch_ids.len(), self.scratch_children.len(), self.scratch_frames.len());
        self.push_child_specs(id);
        let count = self.scratch_ids.len() - ids_base;
        // Child frames are relative to this node, so moving this node does
        // not invalidate anything below it.
        let Self { scratch_children, scratch_frames, .. } = self;
        let inner = Bounds::new(0.0, 0.0, frame.w, frame.h);
        place_children_into(&style, inner, &scratch_children[child_base..], scratch_frames);
        self.scratch_children.truncate(child_base);

        for k in 0..count {
            let child = self.scratch_ids[ids_base + k];
            let child_frame = self.scratch_frames[frames_base + k];
            self.arrange(child, child_frame);
        }
        self.scratch_frames.truncate(frames_base);
        self.scratch_ids.truncate(ids_base);
    }

    /// Fragments cover their parent exactly, so their children's frames,
    /// computed against the parent, are also right relative to them.
    fn place_fragments(&mut self, id: NodeId, w: f32, h: f32) {
        for i in 0..self.nodes.get(id).map_or(0, |n| n.children.len()) {
            let child = self.nodes[id].children[i];
            let node = &mut self.nodes[child];
            if matches!(node.content, Content::Fragment) {
                node.frame = Bounds::new(0.0, 0.0, w, h);
                node.arrange_dirty = false;
                self.place_fragments(child, w, h);
            }
        }
    }

    /// Nodes under `(x, y)` from the root down to the topmost hit, into `path`.
    pub(crate) fn hit_path(&self, x: f32, y: f32, path: &mut Vec<NodeId>) {
        path.clear();
        if let Some(root) = self.root {
            self.hit(root, x, y, path);
        }
    }

    /// Logical-pixel rects covering every node that paints something or
    /// handles the pointer, as of the last layout: where the surface should
    /// take input. Rects inside another one are left out.
    pub(crate) fn input_rects(&self, out: &mut Vec<Rect>) {
        out.clear();
        if let Some(root) = self.root {
            self.collect_input(root, out);
        }
        // Few rects (one per painted node at most); drop the nested ones.
        let contains = |a: &Rect, b: &Rect| {
            a.x <= b.x
                && a.y <= b.y
                && a.x + a.width as i32 >= b.x + b.width as i32
                && a.y + a.height as i32 >= b.y + b.height as i32
        };
        let mut i = 0;
        while i < out.len() {
            let inside = (0..out.len()).any(|j| j != i && contains(&out[j], &out[i]) && (out[j] != out[i] || j < i));
            if inside {
                out.swap_remove(i);
            } else {
                i += 1;
            }
        }
    }

    fn collect_input(&self, id: NodeId, out: &mut Vec<Rect>) {
        let Some(node) = self.nodes.get(id) else { return };
        let p = &node.paint;
        let paints = p.background.is_some() || p.border_width > 0.0 || matches!(node.content, Content::Text(_));
        let handles = node.on_click.is_some() || node.on_hover.is_some();
        if (paints || handles) && !matches!(node.content, Content::Fragment) {
            let v = node.visual;
            let (x0, y0) = (v.x.floor(), v.y.floor());
            let (x1, y1) = ((v.x + v.w).ceil(), (v.y + v.h).ceil());
            if x1 > x0 && y1 > y0 {
                out.push(Rect::new(x0 as i32, y0 as i32, (x1 - x0) as u32, (y1 - y0) as u32));
            }
        }
        for child in &node.children {
            self.collect_input(*child, out);
        }
    }

    fn hit(&self, id: NodeId, x: f32, y: f32, path: &mut Vec<NodeId>) -> bool {
        let Some(node) = self.nodes.get(id) else { return false };
        if !node.visual.contains(x, y) {
            return false;
        }
        path.push(id);
        // Later children are drawn on top, so they are hit first.
        let mut child_hit = false;
        for child in node.children.iter().rev() {
            if self.hit(*child, x, y, path) {
                child_hit = true;
                break;
            }
        }
        // A fragment (`show`, `each`) has no box of its own: it covers its
        // parent, so it must not hide siblings drawn under it unless one of
        // its children is actually hit.
        if !child_hit && matches!(node.content, Content::Fragment) {
            path.pop();
            return false;
        }
        true
    }

    pub(crate) fn node(&self, id: NodeId) -> Option<&Node> {
        self.nodes.get(id)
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

/// The animation's start and end as numbers, or `None` if this change must
/// apply instantly (a value that cannot interpolate on either side).
fn animation_ends<S: Slot>(node: &Node, target: S::T) -> Option<(Vec4, Vec4)> {
    let to = target.to_vec4()?;
    let from = match S::get(node) {
        Some(current) => current.to_vec4()?,
        None => S::T::fade_from(target)?.to_vec4()?,
    };
    Some((from, to))
}

fn apply<S: Slot>(tree: &mut Tree, id: NodeId, v: Vec4) -> bool {
    S::set(tree, id, S::T::from_vec4(v))
}

/// What `node`'s children inherit when it is painted with `ctx`.
fn child_ctx(node: &Node, ctx: PaintCtx) -> PaintCtx {
    PaintCtx {
        origin: (ctx.origin.0 + node.frame.x, ctx.origin.1 + node.frame.y),
        offset: (ctx.offset.0 + node.paint.translate.0, ctx.offset.1 + node.paint.translate.1),
        opacity: ctx.opacity * node.paint.opacity,
    }
}

/// One display-list rebuild. Borrows the tree's parts separately so glyphs
/// can be pushed while nodes are read.
struct Painter<'a> {
    nodes: &'a mut SlotMap<NodeId, Node>,
    quads: &'a mut Vec<Quad>,
    scale: f32,
    damage: &'a mut Vec<Rect>,
    viewport_px: Size,
    atlas_full: &'a mut bool,
}

impl Painter<'_> {
    /// Emits `id`'s quads, then its children's (on top).
    fn paint(&mut self, id: NodeId, ctx: PaintCtx) {
        let Some(node) = self.nodes.get(id) else { return };
        let start = self.quads.len();
        let visual = emit(node, ctx, self.scale, self.quads, self.atlas_full);
        let len = self.quads.len() - start;
        let drawn = summarize(&self.quads[start..]);

        let node = &mut self.nodes[id];
        node.visual = visual;
        node.ctx = ctx;
        node.range = (start, len);
        node.ready = true;
        if drawn != node.drawn {
            add_damage(self.damage, self.viewport_px, node.drawn.map(|d| d.bbox));
            add_damage(self.damage, self.viewport_px, drawn.map(|d| d.bbox));
            node.drawn = drawn;
        }

        let child_ctx = child_ctx(node, ctx);
        for i in 0..self.nodes[id].children.len() {
            let child = self.nodes[id].children[i];
            self.paint(child, child_ctx);
        }
    }
}

/// Appends `node`'s own quads (background, glyphs) to `out` and returns
/// where it is drawn, absolute logical pixels.
fn emit(node: &Node, ctx: PaintCtx, scale: f32, out: &mut Vec<Quad>, atlas_full: &mut bool) -> Bounds {
    let offset = (ctx.offset.0 + node.paint.translate.0, ctx.offset.1 + node.paint.translate.1);
    let opacity = ctx.opacity * node.paint.opacity;
    let f = node.frame;
    let (x, y) = (ctx.origin.0 + f.x, ctx.origin.1 + f.y);
    let visual = Bounds::new(x + offset.0, y + offset.1, f.w, f.h);

    match &node.content {
        Content::Fragment => {}
        Content::Box => {
            if let Some(quad) = make_quad(&node.paint, visual, opacity, scale) {
                out.push(quad);
            }
        }
        Content::Text(text) => {
            if let Some(quad) = make_quad(&node.paint, visual, opacity, scale) {
                out.push(quad);
            }
            if let Some(layout) = &text.layout
                && opacity > 0.0
            {
                emit_glyphs(out, layout, text.color, visual, opacity, scale, atlas_full);
            }
        }
    }
    visual
}

/// Glyph quads for a text node: left-aligned, vertically centered in its
/// frame, on whole buffer pixels.
fn emit_glyphs(
    quads: &mut Vec<Quad>,
    layout: &TextLayout,
    color: Rgba,
    frame: Bounds,
    opacity: f32,
    scale: f32,
    atlas_full: &mut bool,
) {
    let color = Rgba { a: color.a * opacity, ..color };
    let x = (frame.x * scale).round();
    let y = (frame.y * scale + (frame.h - layout.height()) * scale / 2.0).round();
    with_atlas(|atlas| {
        for g in layout.glyphs() {
            match atlas.glyph(layout.font(), g.glyph, layout.px()) {
                Ok(Some(e)) => {
                    let (gx, gy) = (g.x + e.left as f32, g.y - e.top as f32);
                    let rect = [x + gx.round(), y + gy.round(), e.width as f32, e.height as f32];
                    quads.push(Quad::glyph(rect, e.uv, color));
                }
                Ok(None) => {}
                Err(_) => *atlas_full = true,
            }
        }
    });
}

/// Hash and bounding box of a node's quads; `None` if it drew nothing.
fn summarize(quads: &[Quad]) -> Option<Drawn> {
    let first = quads.first()?;
    let mut hasher = DefaultHasher::new();
    let [mut x0, mut y0, w, h] = first.rect;
    let (mut x1, mut y1) = (x0 + w, y0 + h);
    for q in quads {
        for v in q.rect.iter().chain(&q.color).chain(&q.border_color).chain(&q.data) {
            v.to_bits().hash(&mut hasher);
        }
        (q.border_width.to_bits(), q.kind).hash(&mut hasher);
        let [x, y, w, h] = q.rect;
        x0 = x0.min(x);
        y0 = y0.min(y);
        x1 = x1.max(x + w);
        y1 = y1.max(y + h);
    }
    Some(Drawn { hash: hasher.finish(), bbox: [x0, y0, x1 - x0, y1 - y0] })
}

fn buffer_size(viewport: Size, scale: f64) -> Size {
    let s = |v: u32| (f64::from(v) * scale).round() as u32;
    Size::new(s(viewport.width), s(viewport.height))
}

/// The node's background quad in buffer pixels, edges snapped to whole
/// pixels so straight edges stay crisp at fractional scales.
fn make_quad(paint: &Paint, b: Bounds, opacity: f32, scale: f32) -> Option<Quad> {
    let visible = paint.background.is_some() || paint.border_width > 0.0;
    if !visible || opacity <= 0.0 {
        return None;
    }
    let x0 = (b.x * scale).round();
    let y0 = (b.y * scale).round();
    let x1 = ((b.x + b.w) * scale).round();
    let y1 = ((b.y + b.h) * scale).round();
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    if let Some(filled) = paint.fillet {
        let color = paint.background.unwrap_or(Rgba::TRANSPARENT);
        return Some(Quad::fillet(x0, y0, x1 - x0, y1 - y0, color, filled).with_opacity(opacity));
    }
    let quad = Quad::new(x0, y0, x1 - x0, y1 - y0, paint.background.unwrap_or(Rgba::TRANSPARENT))
        .radii(paint.radius.map(|r| r * scale).to_array())
        .border(paint.border_width * scale, paint.border_color)
        .with_opacity(opacity);
    Some(quad)
}

/// Adds a quad bounding box (buffer pixels) to the damage list, grown by
/// 1px for anti-aliasing and clipped to the surface.
fn add_damage(rects: &mut Vec<Rect>, viewport: Size, bbox: Option<[f32; 4]>) {
    let Some([x, y, w, h]) = bbox else { return };
    let x0 = ((x - 1.0).floor().max(0.0)) as i32;
    let y0 = ((y - 1.0).floor().max(0.0)) as i32;
    let x1 = ((x + w + 1.0).ceil() as i32).min(viewport.width as i32);
    let y1 = ((y + h + 1.0).ceil() as i32).min(viewport.height as i32);
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let rect = Rect::new(x0, y0, (x1 - x0) as u32, (y1 - y0) as u32);
    // A node that only changed color has the same old and new box.
    if !rects.contains(&rect) {
        rects.push(rect);
    }
}

fn finish_damage(rects: &mut Vec<Rect>, viewport: Size) -> DamageKind {
    if rects.is_empty() {
        return DamageKind::None;
    }
    if rects.len() > MAX_DAMAGE_RECTS {
        let merged = rects.iter().copied().reduce(union).unwrap_or_default();
        rects.clear();
        rects.push(merged);
    }
    let area: u64 = rects.iter().map(|r| u64::from(r.width) * u64::from(r.height)).sum();
    let total = u64::from(viewport.width) * u64::from(viewport.height);
    // Past half the surface, one full damage is cheaper to describe.
    if area * 2 >= total { DamageKind::Full } else { DamageKind::Partial }
}

fn union(a: Rect, b: Rect) -> Rect {
    let x0 = a.x.min(b.x);
    let y0 = a.y.min(b.y);
    let x1 = (a.x + a.width as i32).max(b.x + b.width as i32);
    let y1 = (a.y + a.height as i32).max(b.y + b.height as i32);
    Rect::new(x0, y0, (x1 - x0) as u32, (y1 - y0) as u32)
}

/// One animatable prop: how to read it from a node and write it back.
/// Each prop is a zero-sized type, so an animation stores a plain function
/// pointer for it (see `apply`) and needs no runtime dispatch.
pub(crate) trait Slot: 'static {
    type T: Interpolate;
    /// Identifies the prop among a node's running animations.
    const KEY: u8;
    /// Distance from the target that counts as arrived.
    const EPSILON: f32;
    fn get(node: &Node) -> Option<Self::T>;
    fn set(tree: &mut Tree, id: NodeId, value: Self::T) -> bool;
}

/// The animatable props.
pub(crate) mod slot {
    use shellous_types::Rgba;

    use super::{Content, Node, NodeId, Slot, Tree};
    use crate::style::{Corners, Length};

    /// A tenth of a logical pixel: invisible even at 2x scale.
    const PX: f32 = 0.1;
    /// About one step of an 8-bit channel.
    const UNIT: f32 = 1.0 / 512.0;

    macro_rules! paint_slot {
        ($name:ident, $key:expr, $eps:expr, $ty:ty, |$node:ident| $get:expr, |$p:ident, $v:ident| $set:expr) => {
            pub(crate) struct $name;

            impl Slot for $name {
                type T = $ty;
                const KEY: u8 = $key;
                const EPSILON: f32 = $eps;

                fn get($node: &Node) -> Option<$ty> {
                    $get
                }

                fn set(tree: &mut Tree, id: NodeId, $v: $ty) -> bool {
                    tree.update_paint(id, |$p| $set)
                }
            }
        };
    }

    paint_slot!(Opacity, 0, UNIT, f32, |n| Some(n.paint.opacity), |p, v| p.opacity = v.clamp(0.0, 1.0));
    paint_slot!(TranslateX, 1, PX, f32, |n| Some(n.paint.translate.0), |p, v| p.translate.0 = v);
    paint_slot!(TranslateY, 2, PX, f32, |n| Some(n.paint.translate.1), |p, v| p.translate.1 = v);
    paint_slot!(Radius, 3, PX, Corners, |n| Some(n.paint.radius), |p, v| p.radius = v.map(|r| r.max(0.0)));
    paint_slot!(BorderWidth, 4, PX, f32, |n| Some(n.paint.border_width), |p, v| p.border_width = v.max(0.0));
    paint_slot!(Background, 5, UNIT, Rgba, |n| n.paint.background, |p, v| p.background = Some(v));
    paint_slot!(BorderColor, 6, UNIT, Rgba, |n| Some(n.paint.border_color), |p, v| p.border_color = v);

    pub(crate) struct TextColor;

    impl Slot for TextColor {
        type T = Rgba;
        const KEY: u8 = 7;
        const EPSILON: f32 = UNIT;

        fn get(node: &Node) -> Option<Rgba> {
            match &node.content {
                Content::Text(t) => Some(t.color),
                _ => None,
            }
        }

        fn set(tree: &mut Tree, id: NodeId, v: Rgba) -> bool {
            tree.set_text_color(id, v)
        }
    }

    pub(crate) struct Width;

    impl Slot for Width {
        type T = Length;
        const KEY: u8 = 8;
        const EPSILON: f32 = PX;

        fn get(node: &Node) -> Option<Length> {
            Some(node.style.width)
        }

        fn set(tree: &mut Tree, id: NodeId, v: Length) -> bool {
            tree.update_layout(id, |s| s.width = v)
        }
    }

    macro_rules! layout_slot {
        ($name:ident, $key:expr, |$node:ident| $get:expr, |$s:ident, $v:ident| $set:expr) => {
            pub(crate) struct $name;

            impl Slot for $name {
                type T = f32;
                const KEY: u8 = $key;
                const EPSILON: f32 = PX;

                fn get($node: &Node) -> Option<f32> {
                    $get
                }

                fn set(tree: &mut Tree, id: NodeId, $v: f32) -> bool {
                    tree.update_layout(id, |$s| $set)
                }
            }
        };
    }

    layout_slot!(Gap, 10, |n| Some(n.style.gap), |s, v| s.gap = v.max(0.0));
    layout_slot!(Grow, 11, |n| Some(n.style.grow), |s, v| s.grow = v.max(0.0));

    pub(crate) struct FontSize;

    impl Slot for FontSize {
        type T = f32;
        const KEY: u8 = 12;
        const EPSILON: f32 = PX;

        fn get(node: &Node) -> Option<f32> {
            match &node.content {
                Content::Text(t) => Some(t.size),
                _ => None,
            }
        }

        fn set(tree: &mut Tree, id: NodeId, v: f32) -> bool {
            tree.set_font_size(id, v.max(1.0))
        }
    }

    pub(crate) struct Height;

    impl Slot for Height {
        type T = Length;
        const KEY: u8 = 9;
        const EPSILON: f32 = PX;

        fn get(node: &Node) -> Option<Length> {
            Some(node.style.height)
        }

        fn set(tree: &mut Tree, id: NodeId, v: Length) -> bool {
            tree.update_layout(id, |s| s.height = v)
        }
    }
}
