//! Conversions for prop setters whose value can come in several types
//! (lengths, pixel amounts).
//!
//! [`shellous_reactive::IntoProp`] has the value type as a free parameter,
//! which leaves `width(signal_of_u32)` ambiguous. [`IntoValue`] fixes the
//! target type instead, so the compiler can rule out the impls that do not
//! convert and pick the right one: `width(20)`, `width(20.5)`,
//! `width(pct(50.0))`, `width(signal)` and `width(move || ...)` all work.

use std::marker::PhantomData;

use shellous_reactive::{Memo, Prop, ReadSignal, Signal};

use crate::style::Length;

/// Value types that convert to a prop's type `T`.
pub trait Convert<T>: 'static {
    fn convert(self) -> T;
}

macro_rules! numbers_convert {
    ($($ty:ty),*) => {$(
        impl Convert<f32> for $ty {
            fn convert(self) -> f32 {
                self as f32
            }
        }

        impl Convert<Length> for $ty {
            fn convert(self) -> Length {
                Length::Px(self as f32)
            }
        }
    )*};
}

numbers_convert!(f32, f64, i32, u32);

impl Convert<Length> for Length {
    fn convert(self) -> Length {
        self
    }
}

/// Anything a setter for `T` accepts: a value, signal, memo, closure or
/// [`Prop`] of a type that [`Convert`]s to `T`. `M` keeps the impls apart;
/// callers never name it.
pub trait IntoValue<T, M> {
    fn into_value(self) -> Prop<T>;
}

#[doc(hidden)]
pub struct Static;
#[doc(hidden)]
pub struct FromFn<V>(PhantomData<V>);
#[doc(hidden)]
pub struct FromReactive<V>(PhantomData<V>);

impl<T: 'static, V: Convert<T>> IntoValue<T, Static> for V {
    fn into_value(self) -> Prop<T> {
        Prop::Static(self.convert())
    }
}

impl<T: 'static, V: Convert<T>, F: Fn() -> V + 'static> IntoValue<T, FromFn<V>> for F {
    fn into_value(self) -> Prop<T> {
        Prop::Dynamic(std::rc::Rc::new(move || self().convert()))
    }
}

impl<T: 'static, V: Convert<T> + Clone> IntoValue<T, FromReactive<V>> for Signal<V> {
    fn into_value(self) -> Prop<T> {
        Prop::Dynamic(std::rc::Rc::new(move || self.get().convert()))
    }
}

impl<T: 'static, V: Convert<T> + Clone> IntoValue<T, FromReactive<V>> for ReadSignal<V> {
    fn into_value(self) -> Prop<T> {
        Prop::Dynamic(std::rc::Rc::new(move || self.get().convert()))
    }
}

impl<T: 'static, V: Convert<T> + Clone> IntoValue<T, FromReactive<V>> for Memo<V> {
    fn into_value(self) -> Prop<T> {
        Prop::Dynamic(std::rc::Rc::new(move || self.get().convert()))
    }
}

impl<T: 'static, V: Convert<T> + Clone> IntoValue<T, FromReactive<V>> for Prop<V> {
    fn into_value(self) -> Prop<T> {
        self.map(V::convert)
    }
}

impl Convert<String> for String {
    fn convert(self) -> String {
        self
    }
}

impl Convert<String> for &'static str {
    fn convert(self) -> String {
        self.to_owned()
    }
}
