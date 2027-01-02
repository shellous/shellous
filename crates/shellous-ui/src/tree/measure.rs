//! Layout: measuring content sizes and arranging frames.

use std::sync::atomic::{AtomicBool, Ordering};

use shellous_text::{TextLayout, default_font};

use super::{Content, FitGlide, NodeId, Tree, slot};
use crate::anim::Transition;
use crate::layout::{Bounds, Child, content_size, place_children_into};
use crate::style::{LayoutStyle, Length};

static WARNED_NO_FONT: AtomicBool = AtomicBool::new(false);

/// A leaf's size plus its own padding.
fn padded(style: &LayoutStyle, (w, h): (f32, f32)) -> (f32, f32) {
    let (pw, ph) = content_size(style, &[]);
    (w + pw, h + ph)
}

/// What `measure` needs to know about a node, copied out of it so that
/// `self` is free to be borrowed again.
enum Kind {
    Text,
    /// A natural size, known without measuring children.
    Leaf(f32, f32),
    /// `scrolls` is the (x, y) scroll axes, for a viewport.
    Container {
        scrolls: Option<(bool, bool)>,
    },
}

impl Tree {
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
        let kind = match &node.content {
            Content::Text(_) => Kind::Text,
            // An image's natural size: one logical pixel per image pixel.
            Content::Image(c) => {
                let (w, h) =
                    c.image.as_ref().map_or((0.0, 0.0), |i| (i.width() as f32, i.height() as f32));
                Kind::Leaf(w, h)
            }
            Content::Viewport(v) => Kind::Container { scrolls: Some(v.axes) },
            _ => Kind::Container { scrolls: None },
        };

        let size = match kind {
            Kind::Text => {
                let text = self.text_size(id);
                padded(&style, text)
            }
            Kind::Leaf(w, h) => padded(&style, (w, h)),
            Kind::Container { scrolls } => self.container_size(id, &style, scrolls),
        };

        let size = self.animated_size(id, size);
        if let Some(node) = self.nodes.get_mut(id) {
            node.measured = Some(size);
        }
        size
    }

    fn container_size(
        &mut self,
        id: NodeId,
        style: &LayoutStyle,
        scrolls: Option<(bool, bool)>,
    ) -> (f32, f32) {
        let (ids_base, child_base) = (self.scratch_ids.len(), self.scratch_children.len());
        self.push_child_specs(id);
        let (w, h) = content_size(style, &self.scratch_children[child_base..]);
        self.scratch_children.truncate(child_base);
        self.scratch_ids.truncate(ids_base);

        let Some((sx, sy)) = scrolls else { return (w, h) };

        // A viewport: on an axis it scrolls, its child does not count: the box
        // is as big as it is given (fill, pct, px), never as the list. The
        // child's size is kept for arranging.
        if let Some(v) = self.viewport_mut(id) {
            v.natural = (w, h);
        }
        let p = style.padding;
        (if sx { p.left + p.right } else { w }, if sy { p.top + p.bottom } else { h })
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
    pub(super) fn arrange(&mut self, id: NodeId, frame: Bounds) {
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
}
