//! Scrolling viewports: wheel and touchpad input, flings, programmatic
//! jumps, and keeping nodes in view.

use std::time::Duration;

use super::{Content, NodeId, ScrollEvent, Tree, slot};
use crate::anim::{Easing, Spring, Transition};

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
    pub(super) target: (f32, f32),
    /// The offset drawn now (animated toward `target`). Clamped to `max`
    /// when drawn, so it may be set before layout knows the range.
    pub(super) shown: (f32, f32),
    /// How far the child can scroll: how much it overflows the box.
    pub(super) max: (f32, f32),
    /// The child's natural size, padding included, from the last measure.
    pub(super) natural: (f32, f32),
}

impl Viewport {
    pub(crate) fn new(x: bool, y: bool) -> Self {
        Self { axes: (x, y), ..Self::default() }
    }

    /// The offset its child is moved by: the shown offset on the axes it
    /// scrolls, within range.
    pub(super) fn offset(&self) -> (f32, f32) {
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

impl Tree {
    pub(super) fn viewport(&self, id: NodeId) -> Option<&Viewport> {
        match &self.nodes.get(id)?.content {
            Content::Viewport(v) => Some(v),
            _ => None,
        }
    }

    pub(super) fn viewport_mut(&mut self, id: NodeId) -> Option<&mut Viewport> {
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
    pub(super) fn apply_scroll_requests(&mut self) {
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

    /// Scrolls the nearest viewport around each node that asked, so the
    /// node is in view: as little as possible, keeping the viewport's
    /// padding as a margin. Needs layout to be up to date.
    pub(super) fn reveal_nodes(&mut self) {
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
}
