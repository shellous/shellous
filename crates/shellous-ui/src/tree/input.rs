//! Where the tree takes pointer and key input.

use std::rc::Rc;

use shellous_types::{CursorShape, Rect};

use super::paint::clips;
use super::{Content, KeyHandler, Node, NodeId, Paint, Tree};
use crate::layout::Bounds;

impl Tree {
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

    /// The cursor set on `id`, or its nearest ancestor, or the default.
    pub(crate) fn cursor_of(&self, id: NodeId) -> CursorShape {
        let mut next = Some(id);
        while let Some(node) = next.and_then(|id| self.node(id)) {
            if let Some(cursor) = node.cursor {
                return cursor;
            }
            next = node.parent;
        }
        CursorShape::default()
    }

    /// `(x, y)` (surface logical pixels) relative to `id`'s top-left corner,
    /// as drawn (transforms included).
    pub(crate) fn local(&self, id: NodeId, x: f32, y: f32) -> Option<(f32, f32)> {
        let v = self.nodes.get(id)?.visual;
        Some((x - v.x, y - v.y))
    }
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
    let handles = h.takes_pointer() || matches!(node.content, Content::Viewport(_));
    (paints || handles) && !matches!(node.content, Content::Fragment)
}

/// The paint props that decide where nodes take input: whether a node
/// paints (see [`takes_input`]), and where it and its children are.
pub(super) fn input_props(p: &Paint) -> (bool, bool, (f32, f32), bool) {
    (p.background.is_some(), p.border_width > 0.0, p.translate, p.clip)
}
