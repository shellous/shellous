//! What prop setters accept, and what each kind of value costs.
//!
//! Every setter takes `impl IntoBind<T, M>`: a plain value, a signal or
//! memo, a closure, or any of those wrapped with [`animated`](crate::animated).
//! The target type `T` is fixed by the setter, so `width(20)`, `width(20.5)`,
//! `width(pct(50.0))`, `width(signal)` and `width(move || ...)` all infer.
//!
//! The kind of value decides the cost:
//! - **plain value**: written into the node once; nothing is kept;
//! - **signal / memo**: one fixed subscription (no dependency tracking);
//! - **closure**: one effect, re-run when what it reads changes.

use std::marker::PhantomData;

use shellous_reactive::{Binding, Memo, Prop, ReadSignal, Signal};

use crate::anim::{Animated, Interpolate, Transition};
use crate::style::{Align, AlignSelf, Corners, Insets, Length};

/// Value types that convert to a prop's type `T`: `8` to `f32` or `Length`,
/// `&str` to `String`, `(4, 8)` to padding, and every type to itself.
pub trait Convert<T>: 'static {
    fn convert(self) -> T;
}

impl<T: 'static> Convert<T> for T {
    fn convert(self) -> T {
        self
    }
}

macro_rules! numbers_convert {
    ($($ty:ty),*) => {$(
        impl Convert<Length> for $ty {
            fn convert(self) -> Length {
                Length::Px(self as f32)
            }
        }

        impl Convert<Corners> for $ty {
            fn convert(self) -> Corners {
                Corners::all(self as f32)
            }
        }

        impl Convert<Insets> for $ty {
            fn convert(self) -> Insets {
                let v = self as f32;
                Insets { left: v, right: v, top: v, bottom: v }
            }
        }
    )*};
}

numbers_convert!(f32, f64, i32, u32);

macro_rules! to_f32 {
    ($($ty:ty),*) => {$(
        impl Convert<f32> for $ty {
            fn convert(self) -> f32 {
                self as f32
            }
        }
    )*};
}

to_f32!(f64, i32, u32);

impl Convert<String> for &'static str {
    fn convert(self) -> String {
        self.to_owned()
    }
}

/// `(horizontal, vertical)` padding.
impl<A: Convert<f32>, B: Convert<f32>> Convert<Insets> for (A, B) {
    fn convert(self) -> Insets {
        let (x, y) = (self.0.convert(), self.1.convert());
        Insets { left: x, right: x, top: y, bottom: y }
    }
}

/// `(left, top, right, bottom)` padding.
impl<A: Convert<f32>, B: Convert<f32>, C: Convert<f32>, D: Convert<f32>> Convert<Insets> for (A, B, C, D) {
    fn convert(self) -> Insets {
        Insets { left: self.0.convert(), top: self.1.convert(), right: self.2.convert(), bottom: self.3.convert() }
    }
}

/// `(top_left, top_right, bottom_right, bottom_left)` corner radii.
impl<A: Convert<f32>, B: Convert<f32>, C: Convert<f32>, D: Convert<f32>> Convert<Corners> for (A, B, C, D) {
    fn convert(self) -> Corners {
        Corners {
            top_left: self.0.convert(),
            top_right: self.1.convert(),
            bottom_right: self.2.convert(),
            bottom_left: self.3.convert(),
        }
    }
}

/// One alignment for both axes.
impl Convert<AlignSelf> for Align {
    fn convert(self) -> AlignSelf {
        AlignSelf { x: self, y: self }
    }
}

/// `(horizontal, vertical)` alignment.
impl Convert<AlignSelf> for (Align, Align) {
    fn convert(self) -> AlignSelf {
        AlignSelf { x: self.0, y: self.1 }
    }
}

/// Subscribes a callback to a signal or memo, returning the subscription.
type Subscribe<T> = Box<dyn FnOnce(Box<dyn FnMut(T)>) -> Binding>;

pub(crate) enum Source<T: 'static> {
    Static(T),
    Signal(Subscribe<T>),
    Computed(Box<dyn Fn() -> T>),
}

/// A prop value ready to bind: where it comes from, and whether it animates.
/// Made by [`IntoBind`]; opaque.
pub struct Bind<T: 'static> {
    pub(crate) source: Source<T>,
    pub(crate) transition: Option<Transition>,
}

impl<T: 'static> Bind<T> {
    fn new(source: Source<T>) -> Self {
        Self { source, transition: None }
    }
}

/// Anything a prop setter for `T` accepts. `M` keeps the impls apart;
/// callers never name it.
pub trait IntoBind<T, M> {
    fn into_bind(self) -> Bind<T>;
}

#[doc(hidden)]
pub struct Static;
#[doc(hidden)]
pub struct FromFn<V>(PhantomData<V>);
#[doc(hidden)]
pub struct FromSignal<V>(PhantomData<V>);
#[doc(hidden)]
pub struct FromAnimated<M>(PhantomData<M>);

impl<T: 'static, V: Convert<T>> IntoBind<T, Static> for V {
    fn into_bind(self) -> Bind<T> {
        Bind::new(Source::Static(self.convert()))
    }
}

impl<T: 'static, V: Convert<T>, F: Fn() -> V + 'static> IntoBind<T, FromFn<V>> for F {
    fn into_bind(self) -> Bind<T> {
        Bind::new(Source::Computed(Box::new(move || self().convert())))
    }
}

macro_rules! reactive_bind {
    ($($source:ident),*) => {$(
        impl<T: 'static, V: Convert<T> + Clone> IntoBind<T, FromSignal<V>> for $source<V> {
            fn into_bind(self) -> Bind<T> {
                Bind::new(Source::Signal(Box::new(move |mut apply| {
                    self.subscribe(move |v: &V| apply(v.clone().convert()))
                })))
            }
        }
    )*};
}

reactive_bind!(Signal, ReadSignal, Memo);

impl<T: 'static, V: Convert<T> + Clone> IntoBind<T, FromSignal<V>> for Prop<V> {
    fn into_bind(self) -> Bind<T> {
        match self {
            Prop::Static(v) => Bind::new(Source::Static(v.convert())),
            Prop::Dynamic(f) => Bind::new(Source::Computed(Box::new(move || f().convert()))),
        }
    }
}

/// Only props of animatable types ([`Interpolate`]) accept animated values.
impl<T: Interpolate, S: IntoBind<T, M>, M> IntoBind<T, FromAnimated<M>> for Animated<S> {
    fn into_bind(self) -> Bind<T> {
        let mut bind = self.source.into_bind();
        bind.transition = Some(self.transition);
        bind
    }
}
