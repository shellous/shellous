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

mod interpolate; // values that can animate, as numbers
mod look; // how a node looks as it arrives or leaves
mod running; // one prop in motion: tweens and springs

#[cfg(test)]
mod tests;

use std::time::Duration;

pub use interpolate::Interpolate;
pub(crate) use interpolate::Vec4;
pub use look::{Look, look};
pub(crate) use running::Running;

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
