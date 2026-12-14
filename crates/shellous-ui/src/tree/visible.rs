//! Telling nodes with an `on_visible` handler where they are.

use std::rc::Rc;

use shellous_types::Size;

use super::{Node, NodeId, PaintCtx, Tree, Visible, VisibleHandler};

/// How far around the visible area a node counts as near, in multiples
/// of the area's size: entering, and leaving.
const NEAR_ENTER: f32 = 0.5;
const NEAR_LEAVE: f32 = 2.0;

/// Works out `node`'s [`Visible`] after it was painted with `ctx`, and
/// queues `id` if it changed.
pub(super) fn note_visibility(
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

impl Tree {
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
}
