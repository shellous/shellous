//! Animated values.
//!
//! A value is made animated where it is defined, together with its timing:
//!
//! ```
//! # use shellous_reactive::signal;
//! # use shellous_types::Rgba;
//! use shellous_ui::{Animate, animated, motion, rect};
//!
//! let active = signal(false);
//! let pill = rect()
//!     .width((move || if active.get() { 36 } else { 20 }).spring())
//!     .background(animated(move || if active.get() { Rgba::WHITE } else { Rgba::BLACK }, motion::FAST));
//! ```
//!
//! Animation is presentation state: the source is bound like any other prop
//! and only sets the target. The in-between values live in the tree, are
//! stepped once per frame and written straight into the node, with no signal
//! writes and no effects. Reading the source in code gives the target.

use std::time::{Duration, Instant};

use shellous_types::Rgba;

use crate::bind::Convert;
use crate::style::{Corners, Length};
use crate::tree::{Node, NodeId, Slot, Tree, apply, slot};

/// Shape of a tween over time, `t` in `0.0..=1.0`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Easing {
    Linear,
    /// Slow start (cubic).
    EaseIn,
    /// Slow end (cubic). The usual choice for UI responses.
    #[default]
    EaseOut,
    /// Slow start and end (cubic).
    EaseInOut,
    /// Slow end with a slight overshoot.
    OutBack,
}

impl Easing {
    pub fn apply(self, t: f32) -> f32 {
        let t = t.clamp(0.0, 1.0);
        match self {
            Self::Linear => t,
            Self::EaseIn => t * t * t,
            Self::EaseOut => 1.0 - (1.0 - t).powi(3),
            Self::EaseInOut if t < 0.5 => 4.0 * t * t * t,
            Self::EaseInOut => 1.0 - (-2.0 * t + 2.0).powi(3) / 2.0,
            Self::OutBack => {
                const C1: f32 = 1.70158;
                const C3: f32 = C1 + 1.0;
                1.0 + C3 * (t - 1.0).powi(3) + C1 * (t - 1.0).powi(2)
            }
        }
    }
}

/// A damped spring. Interruptible: retargeting mid-flight keeps the current
/// velocity, so motion stays continuous. Best for hover and drag responses.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spring {
    pub stiffness: f32,
    pub damping: f32,
    pub mass: f32,
}

impl Spring {
    pub const fn new(stiffness: f32, damping: f32) -> Self {
        Self { stiffness, damping, mass: 1.0 }
    }

    /// Fast, no visible overshoot. Settles in about 0.25 s.
    pub const fn snappy() -> Self {
        Self::new(500.0, 42.0)
    }

    /// Soft and unhurried. Settles in about 0.6 s.
    pub const fn gentle() -> Self {
        Self::new(120.0, 22.0)
    }

    /// Overshoots and wobbles a little.
    pub const fn bouncy() -> Self {
        Self::new(300.0, 14.0)
    }
}

/// How an animated value moves to a new target.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Transition {
    /// Fixed duration with an easing curve. Retargeting restarts from the
    /// current value.
    Tween {
        duration: Duration,
        easing: Easing,
    },
    Spring(Spring),
}

impl Transition {
    pub const fn tween(duration: Duration, easing: Easing) -> Self {
        Self::Tween { duration, easing }
    }
}

impl From<Spring> for Transition {
    fn from(spring: Spring) -> Self {
        Self::Spring(spring)
    }
}

/// Shared timing presets, so a shell's motion feels consistent.
pub mod motion {
    use std::time::Duration;

    use super::{Easing, Spring, Transition};

    /// Small state changes: hover, press.
    pub const FAST: Transition = Transition::tween(Duration::from_millis(120), Easing::EaseOut);
    /// Most transitions.
    pub const NORMAL: Transition = Transition::tween(Duration::from_millis(200), Easing::EaseOut);
    /// Large movements: panels sliding in.
    pub const SLOW: Transition = Transition::tween(Duration::from_millis(350), Easing::EaseInOut);
    /// Interactive responses that may be interrupted.
    pub const SPRING: Transition = Transition::Spring(Spring::snappy());
}

pub(crate) type Vec4 = [f32; 4];

/// Values that can be animated: numbers, colors, pixel lengths.
pub trait Interpolate: Copy + PartialEq + 'static {
    /// As numbers to interpolate; `None` if this value cannot animate
    /// (e.g. a `Fit` length), in which case changes apply instantly.
    fn to_vec4(self) -> Option<Vec4>;
    fn from_vec4(v: Vec4) -> Self;
    /// Where to start when the prop had no value yet. Colors fade in from
    /// transparent; other types jump.
    fn fade_from(_target: Self) -> Option<Self> {
        None
    }
}

impl Interpolate for f32 {
    fn to_vec4(self) -> Option<Vec4> {
        Some([self, 0.0, 0.0, 0.0])
    }

    fn from_vec4(v: Vec4) -> Self {
        v[0]
    }
}

impl Interpolate for Rgba {
    fn to_vec4(self) -> Option<Vec4> {
        Some([self.r, self.g, self.b, self.a])
    }

    fn from_vec4(v: Vec4) -> Self {
        Rgba::new(v[0], v[1], v[2], v[3].clamp(0.0, 1.0))
    }

    fn fade_from(target: Self) -> Option<Self> {
        Some(Rgba { a: 0.0, ..target })
    }
}

impl Interpolate for Corners {
    fn to_vec4(self) -> Option<Vec4> {
        Some(self.to_array())
    }

    fn from_vec4(v: Vec4) -> Self {
        Corners::from_array(v.map(|r| r.max(0.0)))
    }
}

impl Interpolate for Length {
    fn to_vec4(self) -> Option<Vec4> {
        match self {
            Length::Px(v) => Some([v, 0.0, 0.0, 0.0]),
            _ => None,
        }
    }

    fn from_vec4(v: Vec4) -> Self {
        Length::Px(v[0].max(0.0))
    }
}

/// A value plus how it animates. Made by [`animated`] or [`Animate`].
#[derive(Debug, Clone, Copy)]
pub struct Animated<S> {
    pub(crate) source: S,
    pub(crate) transition: Transition,
}

/// Marks `source` (a value, signal, memo or closure) as animated: when it
/// changes, the prop it is bound to moves to the new value with
/// `transition` instead of jumping. The first value applies instantly.
pub fn animated<S>(source: S, transition: impl Into<Transition>) -> Animated<S> {
    Animated { source, transition: transition.into() }
}

/// Shorthands for [`animated`] on any value, signal, memo or closure.
pub trait Animate: Sized {
    /// Animate with `transition`.
    fn animate(self, transition: impl Into<Transition>) -> Animated<Self> {
        animated(self, transition)
    }

    /// Animate with [`Spring::snappy`].
    fn spring(self) -> Animated<Self> {
        animated(self, Spring::snappy())
    }

    /// Animate with a custom spring.
    fn spring_with(self, spring: Spring) -> Animated<Self> {
        animated(self, spring)
    }

    /// Animate with an ease-out tween of `millis` milliseconds.
    fn tween(self, millis: u64) -> Animated<Self> {
        animated(self, Transition::tween(Duration::from_millis(millis), Easing::EaseOut))
    }
}

impl<S> Animate for S {}

/// How a node looks as it arrives or leaves: a few paint props, each at the
/// value to start from ([`Element::enter`](crate::Element::enter)) or to end
/// at ([`Element::exit`](crate::Element::exit)). Props it does not name keep
/// their own value. Made with [`look`].
///
/// ```
/// # use shellous_ui::{look, motion, text};
/// // Fades and slides in from 8 px to the right; fades out in place.
/// let label = text("saved")
///     .enter(look().opacity(0.0).translate_x(8.0), motion::NORMAL)
///     .exit(look().opacity(0.0), motion::FAST);
/// ```
///
/// Only paint props: arriving and leaving never move other nodes.
#[derive(Clone, Default)]
pub struct Look {
    pub(crate) poses: Vec<Pose>,
}

/// One prop of a [`Look`].
#[derive(Clone, Copy)]
pub(crate) struct Pose {
    pub(crate) key: u8,
    pub(crate) epsilon: f32,
    pub(crate) apply: Apply,
    /// The node's own value of this prop, as numbers; `None` if it has none
    /// (no background, not a text): the pose is skipped.
    pub(crate) current: fn(&Node) -> Option<Vec4>,
    pub(crate) value: Vec4,
}

/// An empty [`Look`], to add props to.
pub fn look() -> Look {
    Look::default()
}

impl Look {
    pub fn opacity(self, v: impl Convert<f32>) -> Self {
        self.with::<slot::Opacity>(v.convert())
    }

    /// Offset, logical pixels.
    pub fn translate_x(self, v: impl Convert<f32>) -> Self {
        self.with::<slot::TranslateX>(v.convert())
    }

    /// Offset, logical pixels.
    pub fn translate_y(self, v: impl Convert<f32>) -> Self {
        self.with::<slot::TranslateY>(v.convert())
    }

    pub fn background(self, v: Rgba) -> Self {
        self.with::<slot::Background>(v)
    }

    pub fn radius(self, v: impl Convert<Corners>) -> Self {
        self.with::<slot::Radius>(v.convert())
    }

    pub fn border_width(self, v: impl Convert<f32>) -> Self {
        self.with::<slot::BorderWidth>(v.convert())
    }

    pub fn border_color(self, v: Rgba) -> Self {
        self.with::<slot::BorderColor>(v)
    }

    /// Text color.
    pub fn color(self, v: Rgba) -> Self {
        self.with::<slot::TextColor>(v)
    }

    /// Sets the prop of slot `S`, replacing an earlier value for it.
    fn with<S: Slot>(mut self, v: S::T) -> Self {
        let Some(value) = v.to_vec4() else { return self };
        self.poses.retain(|p| p.key != S::KEY);
        self.poses.push(Pose {
            key: S::KEY,
            epsilon: S::EPSILON,
            apply: apply::<S>,
            current: current::<S>,
            value,
        });
        self
    }
}

fn current<S: Slot>(node: &Node) -> Option<Vec4> {
    S::get(node)?.to_vec4()
}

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn easings_hit_their_endpoints() {
        for e in
            [Easing::Linear, Easing::EaseIn, Easing::EaseOut, Easing::EaseInOut, Easing::OutBack]
        {
            assert!(e.apply(0.0).abs() < 1e-6, "{e:?} at 0");
            assert!((e.apply(1.0) - 1.0).abs() < 1e-6, "{e:?} at 1");
        }
        assert!(Easing::EaseOut.apply(0.5) > 0.5, "ease-out is ahead at the midpoint");
        assert!(Easing::EaseIn.apply(0.5) < 0.5);
        assert!(
            (0..10).map(|i| Easing::OutBack.apply(i as f32 / 10.0)).any(|v| v > 1.0),
            "out-back overshoots"
        );
    }

    fn node() -> NodeId {
        slotmap::SlotMap::<NodeId, ()>::with_key().insert(())
    }

    fn noop(_: &mut Tree, _: NodeId, _: Vec4) -> bool {
        false
    }

    fn running(to: f32, transition: impl Into<Transition>) -> Running {
        Running::new(node(), 0, noop, 0.1, ([0.0; 4], [to, 0.0, 0.0, 0.0]), transition.into())
    }

    #[test]
    fn tween_follows_curve_and_finishes() {
        let t0 = Instant::now();
        let mut r = running(1.0, Transition::tween(Duration::from_millis(100), Easing::Linear));
        assert_eq!(r.step(t0), ([0.0; 4], false), "starts on its first step");
        let (v, done) = r.step(t0 + Duration::from_millis(50));
        assert!((v[0] - 0.5).abs() < 1e-5 && !done);
        let (v, done) = r.step(t0 + Duration::from_millis(100));
        assert_eq!((v[0], done), (1.0, true));
    }

    #[test]
    fn snappy_spring_settles_quickly_without_overshoot() {
        let t0 = Instant::now();
        let mut r = running(100.0, Spring::snappy());
        r.step(t0);
        let mut max = 0.0f32;
        let mut frames = 0;
        loop {
            frames += 1;
            let (v, done) = r.step(t0 + Duration::from_micros(8_333 * frames));
            max = max.max(v[0]);
            if done {
                break;
            }
            assert!(frames < 120, "did not settle within 1 s");
        }
        assert!(max <= 100.5, "overshoot {max}");
        assert!(frames < 60, "took {frames} frames at 120 Hz");
    }

    #[test]
    fn spring_retarget_keeps_velocity() {
        let t0 = Instant::now();
        let mut r = running(100.0, Spring::snappy());
        r.step(t0);
        r.step(t0 + Duration::from_millis(50));
        let moving = r.velocity()[0];
        assert!(moving > 0.0);
        r.retarget([0.0; 4], Spring::snappy().into());
        assert_eq!(r.velocity()[0], moving, "velocity survives retarget");
        r.step(t0 + Duration::from_millis(50));
        let (v, _) = r.step(t0 + Duration::from_millis(58));
        assert!(v[0] > r.from()[0], "still moving forward before turning around");
    }

    #[test]
    fn long_stall_is_capped() {
        let t0 = Instant::now();
        let mut r = running(100.0, Spring::bouncy());
        r.step(t0);
        let (v, _) = r.step(t0 + Duration::from_secs(10));
        assert!(v[0].is_finite() && v[0] < 100.0, "one step covers at most 64 ms");
    }

    #[test]
    fn only_pixel_lengths_interpolate() {
        assert!(Length::Fit.to_vec4().is_none());
        assert_eq!(Length::Px(3.0).to_vec4(), Some([3.0, 0.0, 0.0, 0.0]));
        assert_eq!(Rgba::fade_from(Rgba::WHITE), Some(Rgba::new(1.0, 1.0, 1.0, 0.0)));
    }
}
