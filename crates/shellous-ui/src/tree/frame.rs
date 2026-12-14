//! Preparing a frame: stepping animations, layout, and patching or
//! rebuilding the display list.

use std::time::Instant;

use shellous_text::with_atlas;
use shellous_types::Size;

use super::damage::{add_damage, finish_damage};
use super::paint::{Painter, buffer_size, child_ctx, emit, summarize};
use super::visible::note_visibility;
use super::{Content, DamageKind, NodeId, PaintCtx, ROOT_CTX, Tree};
use crate::layout::Bounds;

impl Tree {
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
}
