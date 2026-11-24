//! The retained node tree of one surface.
//!
//! Work per frame depends on what changed:
//! - nothing: no work, and the surface is not redrawn at all;
//! - paint or transform props only: the display list is rebuilt (one cheap
//!   pass), layout is skipped;
//! - layout props: the changed node and its ancestors are re-measured, and
//!   arrange walks down only where frames changed. Unchanged subtrees keep
//!   their cached sizes and frames.
//!
//! Damage falls out of the display list: each node remembers a hash and
//! bounding box of what it drew last frame, and only nodes whose output
//! changed are damaged.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};

use shellous_gfx::Quad;
use shellous_text::{Font, TextLayout, default_font, with_atlas};
use shellous_types::{Rect, Rgba, Size};
use slotmap::{SlotMap, new_key_type};

use crate::layout::{Bounds, Child, content_size, place_children};
use crate::style::LayoutStyle;

new_key_type! {
    /// A node in a [`Ui`](crate::Ui) tree.
    pub struct NodeId;
}

/// Paint and transform props. Changing these never triggers layout.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Paint {
    pub(crate) background: Option<Rgba>,
    pub(crate) radius: f32,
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
            radius: 0.0,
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
    pub(crate) on_click: Option<ClickHandler>,
    pub(crate) on_hover: Option<HoverHandler>,
}

/// What changed on screen since the last frame, in buffer pixels.
#[derive(Debug, Clone, PartialEq)]
pub enum Damage {
    /// Nothing visible changed: presenting can be skipped.
    None,
    /// Only these regions changed.
    Partial(Vec<Rect>),
    /// Everything changed (first frame, resize, or large changes).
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
    /// Display list rebuilds.
    pub paints: u64,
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
    paint_dirty: bool,
    viewport: Size,
    scale: f64,
    quads: Vec<Quad>,
    stats: UiStats,
    /// Atlas generation the current quads' UVs refer to.
    atlas_generation: u64,
}

impl Tree {
    pub(crate) fn new() -> Self {
        Self {
            nodes: SlotMap::with_key(),
            root: None,
            layout_dirty: true,
            paint_dirty: true,
            viewport: Size::ZERO,
            scale: 1.0,
            quads: Vec::new(),
            stats: UiStats::default(),
            atlas_generation: 0,
        }
    }

    pub(crate) fn create(
        &mut self,
        style: LayoutStyle,
        content: Content,
        on_click: Option<ClickHandler>,
        on_hover: Option<HoverHandler>,
    ) -> NodeId {
        self.layout_dirty = true;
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
            on_click,
            on_hover,
        })
    }

    pub(crate) fn set_children(&mut self, parent: NodeId, children: Vec<NodeId>) {
        for child in &children {
            if let Some(c) = self.nodes.get_mut(*child) {
                c.parent = Some(parent);
            }
        }
        if let Some(node) = self.nodes.get_mut(parent) {
            node.children = children;
        }
        self.mark_layout(parent);
    }

    pub(crate) fn set_root(&mut self, root: NodeId) {
        self.root = Some(root);
        self.layout_dirty = true;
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

    /// Edits a node's layout props. Returns true if they changed.
    pub(crate) fn update_layout(&mut self, id: NodeId, edit: impl FnOnce(&mut LayoutStyle)) -> bool {
        let Some(node) = self.nodes.get_mut(id) else { return false };
        let mut style = node.style;
        edit(&mut style);
        if style == node.style {
            return false;
        }
        node.style = style;
        self.mark_layout(id);
        true
    }

    /// Edits a node's paint props. Returns true if they changed.
    pub(crate) fn update_paint(&mut self, id: NodeId, edit: impl FnOnce(&mut Paint)) -> bool {
        let Some(node) = self.nodes.get_mut(id) else { return false };
        let mut paint = node.paint.clone();
        edit(&mut paint);
        if paint == node.paint {
            return false;
        }
        node.paint = paint;
        self.paint_dirty = true;
        true
    }

    /// Edits a text node. Content, font or size changes relayout; a color
    /// change only repaints. Returns true if anything changed.
    pub(crate) fn update_text(&mut self, id: NodeId, edit: impl FnOnce(&mut Text)) -> bool {
        let Some(Content::Text(text)) = self.nodes.get_mut(id).map(|n| &mut n.content) else { return false };
        let before = (text.content.clone(), text.font.clone(), text.size, text.color);
        edit(text);
        let shape_changed = text.content != before.0 || text.font != before.1 || text.size != before.2;
        let color_changed = text.color != before.3;
        if shape_changed {
            text.layout = None;
            self.mark_layout(id);
        } else if color_changed {
            self.paint_dirty = true;
        }
        shape_changed || color_changed
    }

    pub(crate) fn stats(&self) -> UiStats {
        self.stats
    }

    pub(crate) fn quads(&self) -> &[Quad] {
        &self.quads
    }

    /// Brings layout and the display list up to date for a surface of
    /// `viewport` logical pixels at `scale`, and reports what changed.
    pub(crate) fn prepare(&mut self, viewport: Size, scale: f64) -> Damage {
        let Some(root) = self.root else { return Damage::None };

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
            self.paint_dirty = true;
        }

        if self.layout_dirty {
            self.layout_dirty = false;
            self.paint_dirty = true;
            self.stats.layouts += 1;
            self.arrange(root, Bounds::new(0.0, 0.0, viewport.width as f32, viewport.height as f32));
        }

        if !self.paint_dirty {
            return Damage::None;
        }
        self.paint_dirty = false;
        self.stats.paints += 1;

        let buffer = buffer_size(viewport, scale);
        let mut damage = DamageCollector::new(buffer);
        let mut atlas_reset = false;
        // A second pass only if the glyph atlas filled up mid-paint.
        for _ in 0..2 {
            damage = DamageCollector::new(buffer);
            self.quads.clear();
            let mut atlas_full = false;
            let mut painter = Painter {
                nodes: &mut self.nodes,
                quads: &mut self.quads,
                scale: scale as f32,
                damage: &mut damage,
                atlas_full: &mut atlas_full,
            };
            painter.paint(root, (0.0, 0.0), (0.0, 0.0), 1.0);
            if !atlas_full {
                break;
            }
            with_atlas(|a| a.reset());
            atlas_reset = true;
        }
        self.atlas_generation = with_atlas(|a| a.generation());
        self.stats.quads = self.quads.len();

        if resized || atlas_reset { Damage::Full } else { damage.finish() }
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
            let children = self.child_specs(id);
            content_size(&style, &children)
        };
        if let Some(node) = self.nodes.get_mut(id) {
            node.measured = Some(size);
        }
        size
    }

    /// Layout inputs of `id`'s children, measuring them as needed.
    fn child_specs(&mut self, id: NodeId) -> Vec<Child> {
        let count = self.nodes.get(id).map_or(0, |n| n.children.len());
        (0..count)
            .map(|i| {
                let child = self.nodes[id].children[i];
                let style = self.nodes[child].style;
                Child { width: style.width, height: style.height, grow: style.grow, measured: self.measure(child) }
            })
            .collect()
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

    /// Places `id` at `frame` and its children inside it. Skips the whole
    /// subtree when the frame is unchanged and nothing inside changed.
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
        let children = self.child_specs(id);
        // Child frames are relative to this node, so moving this node does
        // not invalidate anything below it.
        let frames = place_children(&style, Bounds::new(0.0, 0.0, frame.w, frame.h), &children);
        for (i, child_frame) in frames.into_iter().enumerate() {
            let child = self.nodes[id].children[i];
            self.arrange(child, child_frame);
        }
    }

    /// Nodes under `(x, y)` from the root down to the topmost hit.
    pub(crate) fn hit_path(&self, x: f32, y: f32) -> Vec<NodeId> {
        let mut path = Vec::new();
        if let Some(root) = self.root {
            self.hit(root, x, y, &mut path);
        }
        path
    }

    fn hit(&self, id: NodeId, x: f32, y: f32, path: &mut Vec<NodeId>) -> bool {
        let Some(node) = self.nodes.get(id) else { return false };
        if !node.visual.contains(x, y) {
            return false;
        }
        path.push(id);
        // Later children are drawn on top, so they are hit first.
        for child in node.children.iter().rev() {
            if self.hit(*child, x, y, path) {
                break;
            }
        }
        true
    }

    pub(crate) fn node(&self, id: NodeId) -> Option<&Node> {
        self.nodes.get(id)
    }
}

/// One display-list rebuild. Borrows the tree's parts separately so glyphs
/// can be pushed while nodes are read.
struct Painter<'a> {
    nodes: &'a mut SlotMap<NodeId, Node>,
    quads: &'a mut Vec<Quad>,
    scale: f32,
    damage: &'a mut DamageCollector,
    atlas_full: &'a mut bool,
}

impl Painter<'_> {
    /// Emits `id`'s quads, then its children's (on top). `origin` is the
    /// layout position of the parent, `offset` the accumulated translate.
    fn paint(&mut self, id: NodeId, origin: (f32, f32), offset: (f32, f32), opacity: f32) {
        let Some(node) = self.nodes.get(id) else { return };
        let offset = (offset.0 + node.paint.translate.0, offset.1 + node.paint.translate.1);
        let opacity = opacity * node.paint.opacity;
        let f = node.frame;
        let (x, y) = (origin.0 + f.x, origin.1 + f.y);
        let visual = Bounds::new(x + offset.0, y + offset.1, f.w, f.h);

        let start = self.quads.len();
        if let Some(quad) = make_quad(&node.paint, visual, opacity, self.scale) {
            self.quads.push(quad);
        }
        if let Content::Text(text) = &node.content
            && let Some(layout) = &text.layout
            && opacity > 0.0
        {
            emit_glyphs(self.quads, layout, text.color, visual, opacity, self.scale, self.atlas_full);
        }

        let drawn = summarize(&self.quads[start..]);
        let node = &mut self.nodes[id];
        node.visual = visual;
        if drawn != node.drawn {
            self.damage.add(node.drawn.map(|d| d.bbox));
            self.damage.add(drawn.map(|d| d.bbox));
            node.drawn = drawn;
        }

        for i in 0..self.nodes[id].children.len() {
            let child = self.nodes[id].children[i];
            self.paint(child, (x, y), offset, opacity);
        }
    }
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
                    let rect = [x + g.x.round(), y + g.y.round(), e.width as f32, e.height as f32];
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
        for v in q.rect.iter().chain(&q.color).chain(&q.border_color).chain(&q.uv) {
            v.to_bits().hash(&mut hasher);
        }
        (q.radius.to_bits(), q.border_width.to_bits(), q.kind.to_bits()).hash(&mut hasher);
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
    let quad = Quad::new(x0, y0, x1 - x0, y1 - y0, paint.background.unwrap_or(Rgba::TRANSPARENT))
        .radius(paint.radius * scale)
        .border(paint.border_width * scale, paint.border_color)
        .with_opacity(opacity);
    Some(quad)
}

struct DamageCollector {
    viewport: Size,
    rects: Vec<Rect>,
}

impl DamageCollector {
    fn new(viewport: Size) -> Self {
        Self { viewport, rects: Vec::new() }
    }

    fn add(&mut self, bbox: Option<[f32; 4]>) {
        let Some([x, y, w, h]) = bbox else { return };
        // +1px on each side covers the anti-aliased edge.
        let x0 = ((x - 1.0).floor().max(0.0)) as i32;
        let y0 = ((y - 1.0).floor().max(0.0)) as i32;
        let x1 = ((x + w + 1.0).ceil() as i32).min(self.viewport.width as i32);
        let y1 = ((y + h + 1.0).ceil() as i32).min(self.viewport.height as i32);
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        let rect = Rect::new(x0, y0, (x1 - x0) as u32, (y1 - y0) as u32);
        // A node that only changed color has the same old and new box.
        if !self.rects.contains(&rect) {
            self.rects.push(rect);
        }
    }

    fn finish(mut self) -> Damage {
        if self.rects.is_empty() {
            return Damage::None;
        }
        if self.rects.len() > MAX_DAMAGE_RECTS {
            self.rects = vec![self.rects.iter().copied().reduce(union).unwrap_or_default()];
        }
        let area: u64 = self.rects.iter().map(|r| u64::from(r.width) * u64::from(r.height)).sum();
        let total = u64::from(self.viewport.width) * u64::from(self.viewport.height);
        // Past half the surface, one full damage is cheaper to describe.
        if area * 2 >= total { Damage::Full } else { Damage::Partial(self.rects) }
    }
}

fn union(a: Rect, b: Rect) -> Rect {
    let x0 = a.x.min(b.x);
    let y0 = a.y.min(b.y);
    let x1 = (a.x + a.width as i32).max(b.x + b.width as i32);
    let y1 = (a.y + a.height as i32).max(b.y + b.height as i32);
    Rect::new(x0, y0, (x1 - x0) as u32, (y1 - y0) as u32)
}
