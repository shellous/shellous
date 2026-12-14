//! One prop of one node in motion: tweens and springs, stepped per frame.

use std::time::{Duration, Instant};

use super::{Transition, Vec4};
use crate::tree::{NodeId, Tree};

/// Writes an animation value into a node; one plain function per prop, so
/// stepping needs no dispatch on prop kinds and allocates nothing.
pub(crate) type Apply = fn(&mut Tree, NodeId, Vec4) -> bool;

/// Longest time step applied at once, so a stalled surface (hidden, or the
/// first frame after a long idle) does not jump or destabilize the spring.
const MAX_STEP: Duration = Duration::from_millis(64);
/// Spring integration step.
const SUBSTEP: f32 = 1.0 / 240.0;

/// One prop of one node in motion.
pub(crate) struct Running {
    pub(crate) node: NodeId,
    /// Which prop, to find this animation again on retarget.
    pub(crate) key: u8,
    pub(crate) apply: Apply,
    /// Distance from the target that counts as arrived (springs).
    epsilon: f32,
    from: Vec4,
    pub(crate) to: Vec4,
    value: Vec4,
    velocity: Vec4,
    transition: Transition,
    /// Set by the first step, so motion starts on the frame after the change.
    start: Option<Instant>,
    last: Option<Instant>,
}

impl Running {
    pub(crate) fn new(
        node: NodeId,
        key: u8,
        apply: Apply,
        epsilon: f32,
        (from, to): (Vec4, Vec4),
        transition: Transition,
    ) -> Self {
        Self {
            node,
            key,
            apply,
            epsilon,
            from,
            to,
            value: from,
            velocity: [0.0; 4],
            transition,
            start: None,
            last: None,
        }
    }

    /// Points the animation at `to`, starting from where it is now. Springs
    /// keep their velocity; tweens restart their curve.
    pub(crate) fn retarget(&mut self, to: Vec4, transition: Transition) {
        self.from = self.value;
        self.to = to;
        self.transition = transition;
        self.start = None;
        self.last = None;
    }

    /// Advances to `now`. Returns the value to write and whether it arrived.
    pub(crate) fn step(&mut self, now: Instant) -> (Vec4, bool) {
        let start = *self.start.get_or_insert(now);
        let done = match self.transition {
            Transition::Tween { duration, easing } => {
                let t = if duration.is_zero() {
                    1.0
                } else {
                    now.saturating_duration_since(start).as_secs_f32() / duration.as_secs_f32()
                };
                let e = easing.apply(t);
                for i in 0..4 {
                    self.value[i] = self.from[i] + (self.to[i] - self.from[i]) * e;
                }
                t >= 1.0
            }
            Transition::Spring(s) => {
                let last = self.last.unwrap_or(now);
                let mut remaining = now.saturating_duration_since(last).min(MAX_STEP).as_secs_f32();
                while remaining > 0.0 {
                    let h = remaining.min(SUBSTEP);
                    for i in 0..4 {
                        let force = -s.stiffness * (self.value[i] - self.to[i])
                            - s.damping * self.velocity[i];
                        // Semi-implicit Euler: stable for stiff springs at this step.
                        self.velocity[i] += force / s.mass * h;
                        self.value[i] += self.velocity[i] * h;
                    }
                    remaining -= h;
                }
                let eps = self.epsilon;
                (0..4).all(|i| {
                    (self.value[i] - self.to[i]).abs() < eps && self.velocity[i].abs() < eps * 10.0
                })
            }
        };
        self.last = Some(now);
        if done {
            self.value = self.to;
            self.velocity = [0.0; 4];
        }
        (self.value, done)
    }

    #[cfg(test)]
    pub(crate) fn velocity(&self) -> Vec4 {
        self.velocity
    }

    #[cfg(test)]
    pub(crate) fn from(&self) -> Vec4 {
        self.from
    }
}
