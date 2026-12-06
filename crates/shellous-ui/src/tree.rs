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

use std::borrow::Cow;
use std::hash::{Hash, Hasher};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use rustc_hash::FxHasher;
use shellous_gfx::Quad;
use shellous_image::{Fit, Image};
use shellous_text::{Font, TextLayout, default_font, with_atlas};
use shellous_types::{Corner, KeyEvent, Rect, Rgba, Size};
use slotmap::{SlotMap, new_key_type};

use crate::anim::{Easing, Interpolate, Look, Running, Spring, Transition, Vec4};
use crate::layout::{Bounds, Child, content_size, place_children_into};
use crate::style::{Corners, LayoutStyle, Length};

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
    layout: Option<TextLayout>,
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

pub(crate) type ClickHandler = Rc<dyn Fn()>;
pub(crate) type HoverHandler = Rc<dyn Fn(bool)>;
pub(crate) type KeyHandler = Rc<dyn Fn(&KeyEvent) -> bool>;
pub(crate) type ScrollHandler = Rc<dyn Fn(&ScrollEvent) -> bool>;
pub(crate) type VisibleHandler = Rc<dyn Fn(Visible)>;

/// What a node does with input.
#[derive(Default, Clone)]
pub(crate) struct Handlers {
    pub(crate) on_click: Option<ClickHandler>,
    pub(crate) on_hover: Option<HoverHandler>,
    pub(crate) on_key: Option<KeyHandler>,
    pub(crate) on_scroll: Option<ScrollHandler>,
    pub(crate) on_visible: Option<VisibleHandler>,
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

/// How far around the visible area a node counts as near, in multiples
/// of the area's size: entering, and leaving.
const NEAR_ENTER: f32 = 0.5;
const NEAR_LEAVE: f32 = 2.0;

/// Works out `node`'s [`Visible`] after it was painted with `ctx`, and
/// queues `id` if it changed.
fn note_visibility(
    node: &mut Node,
    id: NodeId,
    ctx: PaintCtx,
    scale: f32,
    viewport_px: Size,
    changes: &mut Vec<NodeId>,
) {
    let v = node.visual;
    let (x0, y0, x1, y1) = (v.x * scale, v.y * scale, (v.x + v.w) * scale, (v.y + v.h) * scale);
    let area = ctx.clip.unwrap_or([0.0, 0.0, viewport_px.width as f32, viewport_px.height as f32]);
    let (aw, ah) = ((area[2] - area[0]).max(1.0), (area[3] - area[1]).max(1.0));
    // Gap between the node and the area on each axis; 0 where they overlap.
    let gap_x = (area[0] - x1).max(x0 - area[2]).max(0.0);
    let gap_y = (area[1] - y1).max(y0 - area[3]).max(0.0);
    let within = |m: f32| gap_x <= aw * m && gap_y <= ah * m;
    let was_near = node.visible.is_some_and(|v| v.near);
    let near = if was_near { within(NEAR_LEAVE) } else { within(NEAR_ENTER) };
    // What can actually be seen: the area, within the surface. Nested clips
    // can leave it empty (a scroller scrolled out of its clipping parent),
    // and then nothing in it is on screen.
    let shown = [
        area[0].max(0.0),
        area[1].max(0.0),
        area[2].min(viewport_px.width as f32),
        area[3].min(viewport_px.height as f32),
    ];
    let on_screen = shown[0] < shown[2]
        && shown[1] < shown[3]
        && x0 < shown[2]
        && x1 > shown[0]
        && y0 < shown[3]
        && y1 > shown[1];
    let size = Size::new((v.w * scale).round() as u32, (v.h * scale).round() as u32);
    let visible = Some(Visible { near, on_screen, size });
    if node.visible != visible {
        node.visible = visible;
        changes.push(id);
    }
}

/// One notch of a mouse wheel, in the units the compositor reports.
pub(crate) const WHEEL_NOTCH: f32 = 15.0;

/// A viewport's scrolling state, per axis `(x, y)`, logical pixels. The
/// tree owns it: input, flings and scrolling into view change it directly,
/// with no signal in between.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Viewport {
    /// The axes it scrolls.
    pub(crate) axes: (bool, bool),
    /// Where it is going: wheel notches add up here.
    target: (f32, f32),
    /// The offset drawn now (animated toward `target`). Clamped to `max`
    /// when drawn, so it may be set before layout knows the range.
    shown: (f32, f32),
    /// How far the child can scroll: how much it overflows the box.
    max: (f32, f32),
    /// The child's natural size, padding included, from the last measure.
    natural: (f32, f32),
}

impl Viewport {
    pub(crate) fn new(x: bool, y: bool) -> Self {
        Self { axes: (x, y), ..Self::default() }
    }

    /// The offset its child is moved by: the shown offset on the axes it
    /// scrolls, within range.
    fn offset(&self) -> (f32, f32) {
        let axis = |on: bool, v: f32, max: f32| if on { v.clamp(0.0, max) } else { 0.0 };
        (axis(self.axes.0, self.shown.0, self.max.0), axis(self.axes.1, self.shown.1, self.max.1))
    }
}

/// A programmatic scroll (see [`ScrollHandle`](crate::ScrollHandle)).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum ScrollTo {
    /// To this offset on each given axis.
    To(Option<f32>, Option<f32>),
    /// By this much from where it is going.
    By(f32, f32),
}

/// How a viewport glides to a new offset: wheel notches, scrolling into
/// view, [`ScrollHandle`](crate::ScrollHandle) jumps.
const SCROLL_GLIDE: Transition = Transition::Spring(Spring::snappy());

/// One of a viewport's axes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Axis {
    X,
    Y,
}

impl Axis {
    const BOTH: [Axis; 2] = [Axis::X, Axis::Y];

    fn of<T: Copy>(self, pair: (T, T)) -> T {
        match self {
            Axis::X => pair.0,
            Axis::Y => pair.1,
        }
    }

    fn set<T>(self, pair: &mut (T, T), value: T) {
        match self {
            Axis::X => pair.0 = value,
            Axis::Y => pair.1 = value,
        }
    }
}

/// Where a node to scroll into view lies on one axis, relative to its
/// scrolling ancestor's content, and the margins to keep around it.
#[derive(Debug, Clone, Copy)]
struct Span {
    start: f32,
    len: f32,
    before: f32,
    after: f32,
}

impl Span {
    /// The offset closest to `current` that shows the span with its
    /// margins in a `view`-long box, within `0..=max`. The far edge goes
    /// first, so a span longer than the box shows its start.
    fn offset_to_show(self, current: f32, view: f32, max: f32) -> f32 {
        let lo = self.start - self.before;
        let hi = self.start + self.len + self.after - view;
        current.max(hi).min(lo).clamp(0.0, max)
    }
}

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
    /// Intersection of the clipping ancestors' boxes, buffer pixels
    /// `x0, y0, x1, y1`. `None`: not clipped.
    clip: Option<[f32; 4]>,
}

const ROOT_CTX: PaintCtx =
    PaintCtx { origin: (0.0, 0.0), offset: (0.0, 0.0), opacity: 1.0, clip: None };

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
    pub(crate) handlers: Handlers,
    /// Its nearest scrolling ancestor keeps it in view (see
    /// [`Tree::set_reveal`]).
    reveal: bool,
    /// What its `on_visible` handler was last told.
    visible: Option<Visible>,
    /// Per axis (x, y): glides to a new content size instead of jumping,
    /// while that axis is `Fit` and its width or height binding animates.
    fit_glide: [Option<FitGlide>; 2],
    /// How it leaves when removed (see [`Element::exit`](crate::Element::exit)).
    exit: Option<Box<(Look, Transition)>>,
    /// Removed, animating out: drawn where it was, out of the layout, and
    /// deleted once its animations end ([`Tree::remove`]).
    leaving: bool,
}

/// A `Fit` axis that glides to each new content size.
#[derive(Debug, Clone, Copy)]
struct FitGlide {
    transition: Transition,
    /// The content size last aimed at...
    target: Option<f32>,
    /// ...and the size laid out with on the way there.
    shown: Option<f32>,
}

/// Which way a [`Look`] animates: from it to the node's own values, or
/// back to it.
#[derive(Debug, Clone, Copy)]
enum Way {
    Arrive,
    Leave,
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
    /// Frames after which where the view takes input may have changed:
    /// layouts, rebuilds, and patches that moved nodes or changed whether
    /// they paint. Color and opacity changes do not count.
    pub input_changes: u64,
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
    /// input (see [`input_props`]).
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

    /// Starts `id`'s exit animation, if it has one and is on screen. True if
    /// it is (now or already) leaving.
    fn start_exit(&mut self, id: NodeId) -> bool {
        let Some(node) = self.nodes.get_mut(id) else { return false };
        if node.leaving {
            return true;
        }
        if !node.ready {
            return false;
        }
        let Some(exit) = node.exit.take() else { return false };
        let (look, transition) = *exit;
        let was_clean = self.is_clean();
        let starting = self.running.is_empty();
        let started = self.start_poses(id, &look, transition, Way::Leave);
        if !started {
            return false;
        }
        self.nodes[id].leaving = true;
        self.leaving.push(id);
        if let Some(parent) = self.nodes[id].parent {
            self.mark_layout(parent);
        }
        if starting {
            self.wake(was_clean);
        }
        true
    }

    /// Animates each prop `look` names, with `transition`: from the look's
    /// value to the node's own (arriving) or from the node's own to the
    /// look's (leaving). Props the node has no value for (no
    /// background, not a text) are skipped. True if any started.
    fn start_poses(&mut self, id: NodeId, look: &Look, transition: Transition, way: Way) -> bool {
        let mut started = false;
        for pose in &look.poses {
            let Some(own) = self.nodes.get(id).and_then(|n| (pose.current)(n)) else { continue };
            let (from, to) = match way {
                Way::Arrive => (pose.value, own),
                Way::Leave => (own, pose.value),
            };
            self.running.retain(|r| !(r.node == id && r.key == pose.key));
            (pose.apply)(self, id, from);
            self.running.push(Running::new(
                id,
                pose.key,
                pose.apply,
                pose.epsilon,
                (from, to),
                transition,
            ));
            started = true;
        }
        started
    }

    /// Makes a node that has not been drawn yet arrive from `look`: its
    /// first frame shows the look, then it animates to its own values.
    pub(crate) fn enter(&mut self, id: NodeId, look: &Look, transition: Transition) {
        if self.nodes.get(id).is_none_or(|n| n.ready) {
            return;
        }
        let was_clean = self.is_clean();
        let starting = self.running.is_empty();
        if self.start_poses(id, look, transition, Way::Arrive) && starting {
            self.wake(was_clean);
        }
    }

    /// Makes `id` leave with `look` when removed (see [`Tree::remove`]).
    pub(crate) fn set_exit(&mut self, id: NodeId, look: Look, transition: Transition) {
        if let Some(node) = self.nodes.get_mut(id) {
            node.exit = Some(Box::new((look, transition)));
        }
    }

    /// Removes leaving nodes whose animations have ended.
    fn finish_exits(&mut self) {
        let mut i = 0;
        while i < self.leaving.len() {
            let id = self.leaving[i];
            if self.running.iter().any(|r| r.node == id) {
                i += 1;
            } else {
                self.leaving.swap_remove(i);
                self.remove_now(id);
            }
        }
    }

    /// Removes `id` and its subtree at once.
    fn remove_now(&mut self, id: NodeId) {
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
        self.leaving.retain(|l| nodes.contains_key(*l));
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
    pub(crate) fn update_layout(
        &mut self,
        id: NodeId,
        edit: impl FnOnce(&mut LayoutStyle),
    ) -> bool {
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
        self.input_dirty |= input_props(&paint) != input_props(&node.paint);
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

    fn image_mut(&mut self, id: NodeId) -> Option<&mut ImageContent> {
        match self.nodes.get_mut(id).map(|n| &mut n.content) {
            Some(Content::Image(image)) => Some(image),
            _ => None,
        }
    }

    /// Changes what an image node shows. Repaints only, unless the new
    /// image's size differs: then it is measured again too.
    pub(crate) fn set_image(&mut self, id: NodeId, image: Option<Image>) -> bool {
        let was_clean = self.is_clean();
        let Some(content) = self.image_mut(id) else { return false };
        if content.image == image {
            return false;
        }
        let resized = content.image.as_ref().map(Image::size) != image.as_ref().map(Image::size);
        content.image = image;
        if resized {
            self.mark_layout(id);
        } else {
            self.queue_patch(id);
        }
        self.wake(was_clean);
        true
    }

    /// How an image fills its box: repaints only.
    pub(crate) fn set_fit(&mut self, id: NodeId, fit: Fit) -> bool {
        let was_clean = self.is_clean();
        let Some(content) = self.image_mut(id) else { return false };
        if content.fit == fit {
            return false;
        }
        content.fit = fit;
        self.queue_patch(id);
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

    /// Whether `id`'s nearest scrolling ancestor keeps it in view. Turning
    /// it on scrolls there on the next frame, after layout.
    pub(crate) fn set_reveal(&mut self, id: NodeId, reveal: bool) -> bool {
        let was_clean = self.is_clean();
        let Some(node) = self.nodes.get_mut(id) else { return false };
        if node.reveal == reveal {
            return false;
        }
        node.reveal = reveal;
        if reveal {
            // Nothing else may be dirty: the pending reveal alone makes the
            // tree unclean, so a frame is prepared for it.
            self.reveal_pending.push(id);
            self.wake(was_clean);
        }
        true
    }

    fn viewport(&self, id: NodeId) -> Option<&Viewport> {
        match &self.nodes.get(id)?.content {
            Content::Viewport(v) => Some(v),
            _ => None,
        }
    }

    fn viewport_mut(&mut self, id: NodeId) -> Option<&mut Viewport> {
        match &mut self.nodes.get_mut(id)?.content {
            Content::Viewport(v) => Some(v),
            _ => None,
        }
    }

    /// Sets the offset viewport `id` shows on `axis` (an animation step).
    /// Only its child moves: a repaint, never a relayout, and never a new
    /// input region (the viewport stands for its child there).
    pub(crate) fn set_scroll_shown(&mut self, id: NodeId, axis: Axis, value: f32) -> bool {
        let was_clean = self.is_clean();
        let Some(v) = self.viewport_mut(id) else { return false };
        if axis.of(v.shown) == value {
            return false;
        }
        axis.set(&mut v.shown, value);
        self.queue_patch(id);
        self.wake(was_clean);
        true
    }

    /// Sends viewport `id` toward offset `to` on `axis`: gliding with
    /// `glide`, or there at once (`None`, or not drawn yet).
    fn scroll_axis(&mut self, id: NodeId, axis: Axis, to: f32, glide: Option<Transition>) {
        let Some(v) = self.viewport_mut(id) else { return };
        axis.set(&mut v.target, to);
        match axis {
            Axis::X => self.animate_to::<slot::ScrollX>(id, to, glide),
            Axis::Y => self.animate_to::<slot::ScrollY>(id, to, glide),
        };
    }

    /// Scrolls viewport `id` by `event`, if it is not already at the end
    /// that way. Returns whether it moved.
    pub(crate) fn scroll_by(&mut self, id: NodeId, event: &ScrollEvent) -> bool {
        let Some(&v) = self.viewport(id) else { return false };
        let frame = self.nodes[id].frame;
        let (mut dx, mut dy) = (event.dx, event.dy);
        // A wheel turns vertically: it scrolls a horizontal-only box sideways.
        if v.axes == (true, false) && dx == 0.0 {
            (dx, dy) = (dy, 0.0);
        }
        // A wheel notch moves by a step that grows with the box, like GTK:
        // about 70 px in a 600 px box, so long lists are quick to cross.
        let step = |delta: f32, extent: f32| {
            if event.wheel { delta / WHEEL_NOTCH * extent.max(1.0).powf(2.0 / 3.0) } else { delta }
        };
        let delta = (step(dx, frame.w), step(dy, frame.h));
        // A wheel's notches glide. Fingers move the content 1:1, with no
        // glide trailing behind them.
        let glide = if event.wheel { Some(SCROLL_GLIDE) } else { None };
        let mut moved = false;
        for axis in Axis::BOTH {
            let (d, max) = (axis.of(delta), axis.of(v.max));
            if !axis.of(v.axes) || d == 0.0 {
                continue;
            }
            // Wheel notches add up toward the target; fingers move what is
            // shown (which differs from the target mid-glide or mid-fling).
            let from = if event.wheel { axis.of(v.target) } else { axis.of(v.shown) };
            let current = from.clamp(0.0, max);
            let next = (current + d).clamp(0.0, max);
            if next != current {
                self.scroll_axis(id, axis, next, glide);
                moved = true;
            }
        }
        moved
    }

    /// Kinetic scrolling: keeps viewport `id`'s content moving after the
    /// fingers left the touchpad at `vx, vy` (logical pixels per second),
    /// slowing to a stop. It starts at the finger's speed: an ease-out over
    /// `FLING` covers `v * FLING / 3`. Returns whether it moved.
    pub(crate) fn fling(&mut self, id: NodeId, vx: f32, vy: f32) -> bool {
        const FLING: Duration = Duration::from_millis(800);
        const MIN_SPEED: f32 = 100.0;
        let Some(&v) = self.viewport(id) else { return false };
        let glide = Some(Transition::tween(FLING, Easing::EaseOut));
        let mut moved = false;
        for axis in Axis::BOTH {
            let (speed, max) = (axis.of((vx, vy)), axis.of(v.max));
            if !axis.of(v.axes) || speed.abs() < MIN_SPEED {
                continue;
            }
            let current = axis.of(v.shown).clamp(0.0, max);
            let target = (current + speed * FLING.as_secs_f32() / 3.0).clamp(0.0, max);
            if target != current {
                self.scroll_axis(id, axis, target, glide);
                moved = true;
            }
        }
        moved
    }

    /// Scrolls viewport `id` as a [`ScrollHandle`](crate::ScrollHandle)
    /// asked, gliding there. Done after the next layout, so a jump asked
    /// for together with new content sees that content's range.
    pub(crate) fn scroll_to(&mut self, id: NodeId, to: Option<ScrollTo>) -> bool {
        let Some(to) = to.filter(|_| self.viewport(id).is_some()) else { return false };
        let was_clean = self.is_clean();
        self.scroll_pending.push((id, to));
        self.wake(was_clean);
        true
    }

    /// Applies the [`Tree::scroll_to`] requests. Needs layout to be up to
    /// date.
    fn apply_scroll_requests(&mut self) {
        for i in 0..self.scroll_pending.len() {
            let (id, to) = self.scroll_pending[i];
            let Some(&v) = self.viewport(id) else { continue };
            let targets = match to {
                ScrollTo::To(x, y) => (x, y),
                ScrollTo::By(dx, dy) => (
                    Some(v.target.0.clamp(0.0, v.max.0) + dx),
                    Some(v.target.1.clamp(0.0, v.max.1) + dy),
                ),
            };
            for axis in Axis::BOTH {
                if let (true, Some(t)) = (axis.of(v.axes), axis.of(targets)) {
                    let to = t.clamp(0.0, axis.of(v.max));
                    self.scroll_axis(id, axis, to, Some(SCROLL_GLIDE));
                }
            }
        }
        self.scroll_pending.clear();
    }

    /// Nodes whose [`Visible`] changed since the last call, with the new
    /// value and their handler, to call once the tree is released.
    pub(crate) fn take_visible_changes(&mut self, out: &mut Vec<(VisibleHandler, Visible)>) {
        for id in self.visible_changes.drain(..) {
            if let Some(node) = self.nodes.get(id)
                && let (Some(handler), Some(visible)) = (&node.handlers.on_visible, node.visible)
            {
                out.push((Rc::clone(handler), visible));
            }
        }
    }

    /// Scrolls the nearest viewport around each node that asked, so the
    /// node is in view: as little as possible, keeping the viewport's
    /// padding as a margin. Needs layout to be up to date.
    fn reveal_nodes(&mut self) {
        for i in 0..self.reveal_pending.len() {
            let id = self.reveal_pending[i];
            let Some(node) = self.nodes.get(id).filter(|n| n.reveal) else { continue };
            // Position relative to the viewport's content origin.
            let (mut x, mut y, w, h) = (node.frame.x, node.frame.y, node.frame.w, node.frame.h);
            let mut parent = node.parent;
            while let Some(ancestor) = parent.and_then(|p| self.nodes.get(p)) {
                if matches!(ancestor.content, Content::Viewport(_)) {
                    break;
                }
                x += ancestor.frame.x;
                y += ancestor.frame.y;
                parent = ancestor.parent;
            }
            let Some(scroller) = parent else { continue };
            let Some(&v) = self.viewport(scroller) else { continue };
            let (pad, frame) = (self.nodes[scroller].style.padding, self.nodes[scroller].frame);
            let spans = (
                (Span { start: x, len: w, before: pad.left, after: pad.right }, frame.w),
                (Span { start: y, len: h, before: pad.top, after: pad.bottom }, frame.h),
            );
            for axis in Axis::BOTH {
                if !axis.of(v.axes) {
                    continue;
                }
                let ((span, view), max) = (axis.of(spans), axis.of(v.max));
                let current = axis.of(v.target).clamp(0.0, max);
                let next = span.offset_to_show(current, view, max);
                // Not drawn yet (just built), it starts at the node: no
                // glide from the top, which would pass, show (and load)
                // everything on the way. `animate_to` jumps for it.
                if next != current {
                    self.scroll_axis(scroller, axis, next, Some(SCROLL_GLIDE));
                }
            }
        }
        self.reveal_pending.clear();
    }

    /// Moves an animatable prop toward `target`. With a transition, and the
    /// node already on screen, it animates (or retargets the running
    /// animation); otherwise it applies at once. Returns true if anything
    /// changed.
    pub(crate) fn animate_to<S: Slot>(
        &mut self,
        id: NodeId,
        target: S::T,
        transition: Option<Transition>,
    ) -> bool {
        let Some(node) = self.nodes.get(id) else { return false };
        let ends = transition
            .filter(|_| node.ready)
            .and_then(|t| Some((t, animation_ends::<S>(node, target)?)));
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
                self.running.push(Running::new(
                    id,
                    S::KEY,
                    apply::<S>,
                    S::EPSILON,
                    (from, to),
                    transition,
                ));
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
        if !self.leaving.is_empty() {
            self.finish_exits();
        }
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
                // A new scale is not a content change: sizes jump to it.
                for glide in node.fit_glide.iter_mut().flatten() {
                    (glide.target, glide.shown) = (None, None);
                }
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
            self.arrange(
                root,
                Bounds::new(0.0, 0.0, viewport.width as f32, viewport.height as f32),
            );
        }
        if !self.reveal_pending.is_empty() {
            self.reveal_nodes();
        }
        if !self.scroll_pending.is_empty() {
            self.apply_scroll_requests();
        }

        self.damage.clear();
        let mut atlas_reset = false;
        if !self.rebuild && !self.patch.is_empty() {
            self.stats.patches += 1;
            // Translates and scrolling move nodes too.
            self.layout_moved = true;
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
            self.layout_moved = true;
            // Structure or layout may have changed.
            self.input_dirty = true;
            // Damage from patches that ran before this fallback stays: those
            // nodes already recorded their new output, so the rebuild sees
            // them unchanged and would not damage them again.
            atlas_reset = self.rebuild_display_list(root);
        }
        let viewport_px = buffer_size(viewport, scale);
        for i in 0..self.removed.len() {
            add_damage(&mut self.damage, viewport_px, Some(self.removed[i]));
        }
        self.removed.clear();
        if std::mem::take(&mut self.input_dirty) {
            self.stats.input_changes += 1;
        }
        self.atlas_generation = with_atlas(|a| a.generation());
        self.stats.quads = self.quads.len();
        self.preparing = false;

        if resized || atlas_reset {
            DamageKind::Full
        } else {
            finish_damage(&mut self.damage, viewport_px)
        }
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
                visible_changes: &mut self.visible_changes,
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
        if node.handlers.on_visible.is_some() {
            note_visibility(node, id, ctx, scale, viewport_px, &mut self.visible_changes);
        }
        if drawn != node.drawn {
            add_damage(&mut self.damage, viewport_px, node.drawn.map(|d| d.bbox));
            add_damage(&mut self.damage, viewport_px, drawn.map(|d| d.bbox));
            node.drawn = drawn;
        }

        let child_ctx = child_ctx(node, ctx, scale);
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
            let node = &self.nodes[child];
            if matches!(node.content, Content::Fragment) {
                self.push_layout_children(child);
            } else if !node.leaving {
                // Leaving nodes keep their last frame and take no room.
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
        let scrolls = match &node.content {
            Content::Viewport(v) => Some(v.axes),
            _ => None,
        };
        let is_text = matches!(node.content, Content::Text(_));
        let image_size = match &node.content {
            // An image's natural size: one logical pixel per image pixel.
            Content::Image(c) => {
                Some(c.image.as_ref().map_or((0.0, 0.0), |i| (i.width() as f32, i.height() as f32)))
            }
            _ => None,
        };
        let leaf = if is_text { Some(self.text_size(id)) } else { image_size };
        let size = if let Some((w, h)) = leaf {
            let (pw, ph) = content_size(&style, &[]);
            (w + pw, h + ph)
        } else {
            let (ids_base, child_base) = (self.scratch_ids.len(), self.scratch_children.len());
            self.push_child_specs(id);
            let (w, h) = content_size(&style, &self.scratch_children[child_base..]);
            self.scratch_children.truncate(child_base);
            self.scratch_ids.truncate(ids_base);
            match scrolls {
                None => (w, h),
                // A viewport: on an axis it scrolls, its child does not
                // count: the box is as big as it is given (fill, pct, px),
                // never as the list. The child's size is kept for arranging.
                Some((sx, sy)) => {
                    if let Some(v) = self.viewport_mut(id) {
                        v.natural = (w, h);
                    }
                    let p = style.padding;
                    (if sx { p.left + p.right } else { w }, if sy { p.top + p.bottom } else { h })
                }
            }
        };
        let size = self.animated_size(id, size);
        if let Some(node) = self.nodes.get_mut(id) {
            node.measured = Some(size);
        }
        size
    }

    /// The size to lay `id` out with, given its freshly measured `content`
    /// size: per axis, see [`Tree::glided`].
    fn animated_size(&mut self, id: NodeId, (w, h): (f32, f32)) -> (f32, f32) {
        (self.glided(id, 0, w), self.glided(id, 1, h))
    }

    /// The size to lay `id` out with on `axis` (0: x, 1: y), given its
    /// content size there. Without a glide on that axis, the content size.
    /// With one, the size shown on the way to it after a change: the glide
    /// starts here and steps from the next frame ([`Tree::set_shown`]). The
    /// first layout shows the size at once.
    fn glided(&mut self, id: NodeId, axis: usize, content: f32) -> f32 {
        let Some(node) = self.nodes.get_mut(id) else { return content };
        let fit = [node.style.width, node.style.height][axis] == Length::Fit;
        let ready = node.ready;
        let Some(glide) = node.fit_glide[axis].as_mut() else { return content };
        if !fit {
            // A set size: content changes do not show. Back to `Fit`, the
            // size jumps to the content once.
            (glide.target, glide.shown) = (None, None);
            return content;
        }
        if glide.target == Some(content) {
            return glide.shown.unwrap_or(content);
        }
        glide.target = Some(content);
        let Some(shown) = glide.shown.filter(|_| ready) else {
            glide.shown = Some(content);
            return content;
        };
        // On screen: never applies at once, so it cannot re-enter layout
        // through `set_shown`.
        let transition = Some(glide.transition);
        if axis == 0 {
            self.animate_to::<slot::ShownWidth>(id, content, transition);
        } else {
            self.animate_to::<slot::ShownHeight>(id, content, transition);
        }
        shown
    }

    /// One step of a `Fit` glide: lays `id` out at `size` on `axis`. Only
    /// `id` and its ancestors are measured again; its children keep their
    /// caches.
    pub(crate) fn set_shown(&mut self, id: NodeId, axis: usize, size: f32) -> bool {
        let was_clean = self.is_clean();
        let Some(glide) = self.nodes.get_mut(id).and_then(|n| n.fit_glide[axis].as_mut()) else {
            return false;
        };
        if glide.shown == Some(size) {
            return false;
        }
        glide.shown = Some(size);
        self.mark_layout(id);
        self.wake(was_clean);
        true
    }

    /// Makes `id` glide to each new content size on `axis` (0: x, 1: y)
    /// with `transition`, while that axis is `Fit`.
    pub(crate) fn set_fit_glide(&mut self, id: NodeId, axis: usize, transition: Transition) {
        if let Some(node) = self.nodes.get_mut(id) {
            node.fit_glide[axis] = Some(FitGlide { transition, target: None, shown: None });
        }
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
        let Some(Content::Text(text)) = self.nodes.get_mut(id).map(|n| &mut n.content) else {
            return (0.0, 0.0);
        };
        if text.layout.is_none() {
            let Some(font) = text.font.clone().or_else(default_font) else {
                if !WARNED_NO_FONT.swap(true, Ordering::Relaxed) {
                    tracing::warn!(
                        "text has no font: set one with .font() or shellous_text::set_default_font"
                    );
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
            if let Content::Viewport(v) = &mut node.content {
                v.max = (0.0, 0.0);
            }
            return;
        }
        let style = node.style;
        // A viewport needs its child's natural size; measuring caches it,
        // so this is free unless it is the root (which nothing measures).
        let scrolls = match node.content {
            Content::Viewport(_) => {
                self.measure(id);
                self.viewport(id).map(|v| (v.axes, v.natural))
            }
            _ => None,
        };
        self.place_fragments(id, frame.w, frame.h);

        let (ids_base, child_base, frames_base) =
            (self.scratch_ids.len(), self.scratch_children.len(), self.scratch_frames.len());
        self.push_child_specs(id);
        let count = self.scratch_ids.len() - ids_base;
        // Child frames are relative to this node, so moving this node does
        // not invalidate anything below it. A viewport lays its child out at
        // its natural size on the axes it scrolls (at least the box's).
        let inner = match scrolls {
            Some(((sx, sy), (nw, nh))) => Bounds::new(
                0.0,
                0.0,
                if sx { frame.w.max(nw) } else { frame.w },
                if sy { frame.h.max(nh) } else { frame.h },
            ),
            None => Bounds::new(0.0, 0.0, frame.w, frame.h),
        };
        let Self { scratch_children, scratch_frames, .. } = self;
        place_children_into(&style, inner, &scratch_children[child_base..], scratch_frames);
        self.scratch_children.truncate(child_base);

        // How far the child reaches past the box (padding kept at the far
        // end): the scroll range.
        if scrolls.is_some() {
            let (mut right, mut bottom) = (0.0f32, 0.0f32);
            for b in &self.scratch_frames[frames_base..frames_base + count] {
                right = right.max(b.x + b.w);
                bottom = bottom.max(b.y + b.h);
            }
            let max = (
                (right + style.padding.right - frame.w).max(0.0),
                (bottom + style.padding.bottom - frame.h).max(0.0),
            );
            if let Some(v) = self.viewport_mut(id) {
                v.max = max;
            }
        }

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
            self.collect_input(root, None, out);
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
            let inside = (0..out.len())
                .any(|j| j != i && contains(&out[j], &out[i]) && (out[j] != out[i] || j < i));
            if inside {
                out.swap_remove(i);
            } else {
                i += 1;
            }
        }
    }

    /// `clip`: the clipping ancestors' boxes, logical pixels.
    fn collect_input(&self, id: NodeId, clip: Option<Bounds>, out: &mut Vec<Rect>) {
        let Some(node) = self.nodes.get(id).filter(|n| !n.leaving) else { return };
        let clips = clips(node);
        let visible = clip.map_or(node.visual, |c| c.intersect(node.visual));
        if takes_input(node) {
            let v = visible;
            let (x0, y0) = (v.x.floor(), v.y.floor());
            let (x1, y1) = ((v.x + v.w).ceil(), (v.y + v.h).ceil());
            if x1 > x0 && y1 > y0 {
                out.push(Rect::new(x0 as i32, y0 as i32, (x1 - x0) as u32, (y1 - y0) as u32));
            }
            // Its children are clipped to the rect just added: theirs would
            // all be dropped as nested. A long scrolling list costs nothing.
            if clips {
                return;
            }
        }
        let child_clip = if clips { Some(visible) } else { clip };
        for child in &node.children {
            self.collect_input(*child, child_clip, out);
        }
    }

    /// Every key handler in the tree, in the order keys reach them: the
    /// reverse of drawing order, so children before their parent and later
    /// siblings (drawn on top) before earlier ones.
    pub(crate) fn key_handlers(&self, out: &mut Vec<KeyHandler>) {
        out.clear();
        if let Some(root) = self.root {
            self.collect_keys(root, out);
        }
        out.reverse();
    }

    fn collect_keys(&self, id: NodeId, out: &mut Vec<KeyHandler>) {
        let Some(node) = self.nodes.get(id).filter(|n| !n.leaving) else { return };
        if let Some(handler) = &node.handlers.on_key {
            out.push(Rc::clone(handler));
        }
        for child in &node.children {
            self.collect_keys(*child, out);
        }
    }

    fn hit(&self, id: NodeId, x: f32, y: f32, path: &mut Vec<NodeId>) -> bool {
        // A leaving node is only a picture: input goes to what is under it.
        let Some(node) = self.nodes.get(id).filter(|n| !n.leaving) else { return false };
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

pub(crate) fn apply<S: Slot>(tree: &mut Tree, id: NodeId, v: Vec4) -> bool {
    S::set(tree, id, S::T::from_vec4(v))
}

/// Whether `node`'s box takes pointer input: it paints something or
/// handles the pointer. Fragments have no box.
fn takes_input(node: &Node) -> bool {
    let p = &node.paint;
    let paints = p.background.is_some()
        || p.border_width > 0.0
        || match &node.content {
            Content::Text(_) => true,
            Content::Image(c) => c.image.is_some(),
            Content::Box | Content::Fragment | Content::Viewport(_) => false,
        };
    let h = &node.handlers;
    let handles = h.on_click.is_some()
        || h.on_hover.is_some()
        || h.on_scroll.is_some()
        || matches!(node.content, Content::Viewport(_));
    (paints || handles) && !matches!(node.content, Content::Fragment)
}

/// The paint props that decide where nodes take input: whether a node
/// paints (see [`takes_input`]), and where it and its children are.
fn input_props(p: &Paint) -> (bool, bool, (f32, f32), bool) {
    (p.background.is_some(), p.border_width > 0.0, p.translate, p.clip)
}

/// What `node`'s children inherit when it is painted with `ctx`.
/// `node.visual` must be up to date (painting sets it before the children).
fn child_ctx(node: &Node, ctx: PaintCtx, scale: f32) -> PaintCtx {
    let (sx, sy) = match &node.content {
        Content::Viewport(v) => v.offset(),
        _ => (0.0, 0.0),
    };
    let clip = if clips(node) {
        // Snapped like the node's own box, so the clip edge and the box
        // edge are the same pixel.
        let own = snap(node.visual, scale).unwrap_or([0.0; 4]);
        Some(match ctx.clip {
            Some(c) => [c[0].max(own[0]), c[1].max(own[1]), c[2].min(own[2]), c[3].min(own[3])],
            None => own,
        })
    } else {
        ctx.clip
    };
    PaintCtx {
        origin: (ctx.origin.0 + node.frame.x, ctx.origin.1 + node.frame.y),
        offset: (
            ctx.offset.0 + node.paint.translate.0 - sx,
            ctx.offset.1 + node.paint.translate.1 - sy,
        ),
        opacity: ctx.opacity * node.paint.opacity,
        clip,
    }
}

/// Whether `node` draws its children only inside its box: it clips, or is
/// a viewport.
fn clips(node: &Node) -> bool {
    node.paint.clip || matches!(node.content, Content::Viewport(_))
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
    visible_changes: &'a mut Vec<NodeId>,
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
        if node.handlers.on_visible.is_some() {
            note_visibility(node, id, ctx, self.scale, self.viewport_px, self.visible_changes);
        }
        if drawn != node.drawn {
            add_damage(self.damage, self.viewport_px, node.drawn.map(|d| d.bbox));
            add_damage(self.damage, self.viewport_px, drawn.map(|d| d.bbox));
            node.drawn = drawn;
        }

        let child_ctx = child_ctx(node, ctx, self.scale);
        for i in 0..self.nodes[id].children.len() {
            let child = self.nodes[id].children[i];
            self.paint(child, child_ctx);
        }
    }
}

/// Appends `node`'s own quads (background, glyphs) to `out` and returns
/// where it is drawn, absolute logical pixels.
fn emit(
    node: &Node,
    ctx: PaintCtx,
    scale: f32,
    out: &mut Vec<Quad>,
    atlas_full: &mut bool,
) -> Bounds {
    let offset = (ctx.offset.0 + node.paint.translate.0, ctx.offset.1 + node.paint.translate.1);
    let opacity = ctx.opacity * node.paint.opacity;
    let f = node.frame;
    let (x, y) = (ctx.origin.0 + f.x, ctx.origin.1 + f.y);
    let visual = Bounds::new(x + offset.0, y + offset.1, f.w, f.h);

    // Scrolled out of a clipping ancestor: nothing to draw, and no glyphs to
    // rasterize or image to upload for it.
    if let Some(clip) = ctx.clip
        && !matches!(node.content, Content::Fragment)
        && snap(visual, scale).is_none_or(|[x0, y0, x1, y1]| {
            x1 + 1.0 <= clip[0] || y1 + 1.0 <= clip[1] || x0 - 1.0 >= clip[2] || y0 - 1.0 >= clip[3]
        })
    {
        return visual;
    }
    let start = out.len();

    match &node.content {
        Content::Fragment => {}
        Content::Box | Content::Viewport(_) => {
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
        Content::Image(content) => {
            // Background under the image, border over it.
            let paint = &node.paint;
            out.extend(box_quad(paint, paint.background, 0.0, visual, opacity, scale));
            if let Some(image) = &content.image {
                out.extend(image_quad(image, content.fit, paint, visual, opacity, scale));
            }
            out.extend(box_quad(paint, None, paint.border_width, visual, opacity, scale));
        }
    }

    // Partly visible: each quad carries the clip; quads wholly outside go.
    if let Some(clip) = ctx.clip {
        let mut kept = start;
        for i in start..out.len() {
            if let Some(quad) = out[i].clipped(clip) {
                out[kept] = quad;
                kept += 1;
            }
        }
        out.truncate(kept);
    }
    visual
}

/// The quad showing `image` in box `b` (logical pixels) with `fit`, with
/// the box's corner radii.
fn image_quad(
    image: &Image,
    fit: Fit,
    paint: &Paint,
    b: Bounds,
    opacity: f32,
    scale: f32,
) -> Option<Quad> {
    let [x0, y0, x1, y1] = snap(b, scale)?;
    if opacity <= 0.0 {
        return None;
    }
    let (bw, bh) = (x1 - x0, y1 - y0);
    let (iw, ih) = (image.width() as f32, image.height() as f32);
    let (rect, uv) = match fit {
        Fit::Fill => ([x0, y0, bw, bh], [0.0, 0.0, 1.0, 1.0]),
        Fit::Cover => {
            // Show the centre of the image, cropped to the box's shape.
            let (box_aspect, image_aspect) = (bw / bh, iw / ih);
            let uv = if image_aspect > box_aspect {
                let w = box_aspect / image_aspect;
                [(1.0 - w) / 2.0, 0.0, (1.0 + w) / 2.0, 1.0]
            } else {
                let h = image_aspect / box_aspect;
                [0.0, (1.0 - h) / 2.0, 1.0, (1.0 + h) / 2.0]
            };
            ([x0, y0, bw, bh], uv)
        }
        Fit::Contain => {
            let s = (bw / iw).min(bh / ih);
            let (w, h) = ((iw * s).round().max(1.0), (ih * s).round().max(1.0));
            let (x, y) = (x0 + ((bw - w) / 2.0).round(), y0 + ((bh - h) / 2.0).round());
            ([x, y, w, h], [0.0, 0.0, 1.0, 1.0])
        }
    };
    Some(
        Quad::image(rect, uv, image.id(), opacity)
            .radii(paint.radius.map(|r| r * scale).to_array()),
    )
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
    // The visible part of a quad: its rect, cut to its clip.
    let visible = |q: &Quad| {
        let [x, y, w, h] = q.rect;
        let c = q.clip;
        if c[2] > c[0] {
            [x.max(c[0]), y.max(c[1]), (x + w).min(c[2]), (y + h).min(c[3])]
        } else {
            [x, y, x + w, y + h]
        }
    };
    let [mut x0, mut y0, mut x1, mut y1] = visible(quads.first()?);
    let mut hasher = FxHasher::default();
    for q in quads {
        for v in q.rect.iter().chain(&q.color).chain(&q.border_color).chain(&q.data).chain(&q.clip)
        {
            v.to_bits().hash(&mut hasher);
        }
        (q.border_width.to_bits(), q.kind).hash(&mut hasher);
        let [qx0, qy0, qx1, qy1] = visible(q);
        x0 = x0.min(qx0);
        y0 = y0.min(qy0);
        x1 = x1.max(qx1);
        y1 = y1.max(qy1);
    }
    Some(Drawn { hash: hasher.finish(), bbox: [x0, y0, (x1 - x0).max(0.0), (y1 - y0).max(0.0)] })
}

fn buffer_size(viewport: Size, scale: f64) -> Size {
    let s = |v: u32| (f64::from(v) * scale).round() as u32;
    Size::new(s(viewport.width), s(viewport.height))
}

/// The node's background quad in buffer pixels, edges snapped to whole
/// pixels so straight edges stay crisp at fractional scales.
fn make_quad(paint: &Paint, b: Bounds, opacity: f32, scale: f32) -> Option<Quad> {
    box_quad(paint, paint.background, paint.border_width, b, opacity, scale)
}

/// [`make_quad`] with the fill and border given separately, so they can be
/// drawn as two layers.
fn box_quad(
    paint: &Paint,
    background: Option<Rgba>,
    border_width: f32,
    b: Bounds,
    opacity: f32,
    scale: f32,
) -> Option<Quad> {
    let visible = background.is_some() || border_width > 0.0;
    if !visible || opacity <= 0.0 {
        return None;
    }
    let [x0, y0, x1, y1] = snap(b, scale)?;
    if let Some(filled) = paint.fillet {
        let color = background.unwrap_or(Rgba::TRANSPARENT);
        return Some(Quad::fillet(x0, y0, x1 - x0, y1 - y0, color, filled).with_opacity(opacity));
    }
    let quad = Quad::new(x0, y0, x1 - x0, y1 - y0, background.unwrap_or(Rgba::TRANSPARENT))
        .radii(paint.radius.map(|r| r * scale).to_array())
        .border(border_width * scale, paint.border_color)
        .with_opacity(opacity);
    Some(quad)
}

/// `b` in buffer pixels as `x0, y0, x1, y1`, edges on whole pixels.
/// `None` if nothing of it is left.
fn snap(b: Bounds, scale: f32) -> Option<[f32; 4]> {
    let x0 = (b.x * scale).round();
    let y0 = (b.y * scale).round();
    let x1 = ((b.x + b.w) * scale).round();
    let y1 = ((b.y + b.h) * scale).round();
    (x1 > x0 && y1 > y0).then_some([x0, y0, x1, y1])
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
    // A node that only changed color has the same old and new box. Past
    // `MAX_DAMAGE_RECTS` they are merged into one anyway: skip the search,
    // which would make a frame touching many nodes quadratic.
    if rects.len() > MAX_DAMAGE_RECTS || !rects.contains(&rect) {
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

    use super::{Axis, Content, Node, NodeId, Slot, Tree, Viewport};
    use crate::style::{Corners, Length};

    /// A tenth of a logical pixel: invisible even at 2x scale.
    const PX: f32 = 0.1;
    /// About one step of an 8-bit channel.
    const UNIT: f32 = 1.0 / 512.0;

    /// Declares a [`Slot`]: `$name`, key, epsilon, type, how to read it from a
    /// node, and how to write it into the tree.
    macro_rules! slot {
        (
            $name:ident, $key:expr, $eps:expr, $ty:ty,
            |$node:ident| $get:expr,
            |$tree:ident, $id:ident, $v:ident| $set:expr
        ) => {
            pub(crate) struct $name;

            impl Slot for $name {
                type T = $ty;
                const KEY: u8 = $key;
                const EPSILON: f32 = $eps;

                fn get($node: &Node) -> Option<$ty> {
                    $get
                }

                fn set($tree: &mut Tree, $id: NodeId, $v: $ty) -> bool {
                    $set
                }
            }
        };
    }

    /// A paint prop: changing it repaints, never relayouts.
    macro_rules! paint_slot {
        ($name:ident, $key:expr, $eps:expr, $ty:ty, |$node:ident| $get:expr, |$p:ident, $v:ident| $set:expr) => {
            slot!($name, $key, $eps, $ty, |$node| $get, |tree, id, $v| tree
                .update_paint(id, |$p| $set));
        };
    }

    /// A layout prop: changing it re-measures the node and its ancestors.
    macro_rules! layout_slot {
        ($name:ident, $key:expr, $ty:ty, |$node:ident| $get:expr, |$s:ident, $v:ident| $set:expr) => {
            slot!($name, $key, PX, $ty, |$node| $get, |tree, id, $v| tree
                .update_layout(id, |$s| $set));
        };
    }

    /// A viewport's prop; `None` on other nodes.
    fn viewport<T>(node: &Node, get: impl FnOnce(&Viewport) -> T) -> Option<T> {
        match &node.content {
            Content::Viewport(v) => Some(get(v)),
            _ => None,
        }
    }

    /// A text node's prop; `None` on other nodes.
    fn text<T>(node: &Node, get: impl FnOnce(&super::Text) -> T) -> Option<T> {
        match &node.content {
            Content::Text(t) => Some(get(t)),
            _ => None,
        }
    }

    // Paint.
    paint_slot!(Opacity, 0, UNIT, f32, |n| Some(n.paint.opacity), |p, v| p.opacity =
        v.clamp(0.0, 1.0));
    paint_slot!(TranslateX, 1, PX, f32, |n| Some(n.paint.translate.0), |p, v| p.translate.0 = v);
    paint_slot!(TranslateY, 2, PX, f32, |n| Some(n.paint.translate.1), |p, v| p.translate.1 = v);
    paint_slot!(Radius, 3, PX, Corners, |n| Some(n.paint.radius), |p, v| p.radius =
        v.map(|r| r.max(0.0)));
    paint_slot!(BorderWidth, 4, PX, f32, |n| Some(n.paint.border_width), |p, v| p.border_width =
        v.max(0.0));
    paint_slot!(Background, 5, UNIT, Rgba, |n| n.paint.background, |p, v| p.background = Some(v));
    paint_slot!(BorderColor, 6, UNIT, Rgba, |n| Some(n.paint.border_color), |p, v| p
        .border_color =
        v);
    // A viewport's shown offset: moves its child, never relayouts.
    slot!(ScrollX, 7, PX, f32, |n| viewport(n, |v| v.shown.0), |tree, id, v| tree
        .set_scroll_shown(id, Axis::X, v));
    slot!(ScrollY, 8, PX, f32, |n| viewport(n, |v| v.shown.1), |tree, id, v| tree
        .set_scroll_shown(id, Axis::Y, v));

    // Text. A color change repaints; a size change relayouts.
    slot!(TextColor, 9, UNIT, Rgba, |n| text(n, |t| t.color), |tree, id, v| tree
        .set_text_color(id, v));
    slot!(FontSize, 10, PX, f32, |n| text(n, |t| t.size), |tree, id, v| tree
        .set_font_size(id, v.max(1.0)));

    // Layout.
    layout_slot!(Width, 11, Length, |n| Some(n.style.width), |s, v| s.width = v);
    layout_slot!(Height, 12, Length, |n| Some(n.style.height), |s, v| s.height = v);
    layout_slot!(Gap, 13, f32, |n| Some(n.style.gap), |s, v| s.gap = v.max(0.0));
    layout_slot!(Grow, 14, f32, |n| Some(n.style.grow), |s, v| s.grow = v.max(0.0));
    // The size laid out with on a `Fit` axis, while it glides to new content.
    slot!(ShownWidth, 15, PX, f32, |n| n.fit_glide[0].and_then(|g| g.shown), |tree, id, v| tree
        .set_shown(id, 0, v));
    slot!(ShownHeight, 16, PX, f32, |n| n.fit_glide[1].and_then(|g| g.shown), |tree, id, v| tree
        .set_shown(id, 1, v));
}
