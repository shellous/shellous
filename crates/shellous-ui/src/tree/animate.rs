//! Enter and exit looks, and stepping animated props.

use std::time::Instant;

use super::{Node, NodeId, Slot, Tree};
use crate::anim::{Interpolate, Look, Running, Transition, Vec4};

/// Which way a [`Look`] animates: from it to the node's own values, or
/// back to it.
#[derive(Debug, Clone, Copy)]
enum Way {
    Arrive,
    Leave,
}

impl Tree {
    /// Starts `id`'s exit animation, if it has one and is on screen. True if
    /// it is (now or already) leaving.
    pub(super) fn start_exit(&mut self, id: NodeId) -> bool {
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
    pub(super) fn remove_now(&mut self, id: NodeId) {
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
    pub(super) fn step_animations(&mut self, now: Instant) {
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
