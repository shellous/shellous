use std::fmt;
use std::rc::Rc;

use crate::{Effect, Memo, ReadSignal, Signal, effect};

/// A value that is either fixed or reactive.
///
/// UI properties take `impl IntoProp<T, M>`, so one setter accepts a plain
/// value, a [`Signal`], a [`Memo`] or a closure:
///
/// ```
/// use shellous_reactive::{IntoProp, Prop, signal};
///
/// fn width<M>(w: impl IntoProp<u32, M>) -> Prop<u32> { w.into_prop() }
///
/// let n = signal(3);
/// assert!(width(10).is_static());
/// assert_eq!(width(n).get(), 3);
/// assert_eq!(width(move || n.get() * 2).get(), 6);
/// ```
pub enum Prop<T: 'static> {
    Static(T),
    Dynamic(Rc<dyn Fn() -> T>),
}

impl<T: 'static> Prop<T> {
    /// The current value. Tracked when dynamic.
    pub fn get(&self) -> T
    where
        T: Clone,
    {
        match self {
            Self::Static(v) => v.clone(),
            Self::Dynamic(f) => f(),
        }
    }

    /// Converts the value. A static prop is converted once, now; a dynamic
    /// one on every read.
    pub fn map<U: 'static>(self, f: impl Fn(T) -> U + 'static) -> Prop<U> {
        match self {
            Self::Static(v) => Prop::Static(f(v)),
            Self::Dynamic(g) => Prop::Dynamic(Rc::new(move || f(g()))),
        }
    }

    pub fn is_static(&self) -> bool {
        matches!(self, Self::Static(_))
    }

    /// Calls `apply` with the value now, and again on every change.
    ///
    /// A static value costs nothing beyond the one call: no effect is created.
    /// Returns the effect for a dynamic value.
    pub fn bind(self, mut apply: impl FnMut(T) + 'static) -> Option<Effect> {
        match self {
            Self::Static(v) => {
                apply(v);
                None
            }
            Self::Dynamic(f) => Some(effect(move || apply(f()))),
        }
    }
}

impl<T: Clone + 'static> Clone for Prop<T> {
    fn clone(&self) -> Self {
        match self {
            Self::Static(v) => Self::Static(v.clone()),
            Self::Dynamic(f) => Self::Dynamic(Rc::clone(f)),
        }
    }
}

impl<T: fmt::Debug + 'static> fmt::Debug for Prop<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Static(v) => f.debug_tuple("Static").field(v).finish(),
            Self::Dynamic(_) => f.write_str("Dynamic(..)"),
        }
    }
}

/// Conversion into a [`Prop`]. `M` is a marker that keeps the impls apart;
/// callers never name it.
pub trait IntoProp<T: 'static, M> {
    fn into_prop(self) -> Prop<T>;
}

#[doc(hidden)]
pub struct StaticMarker;
#[doc(hidden)]
pub struct FnMarker;
#[doc(hidden)]
pub struct ReactiveMarker;

impl<T: 'static> IntoProp<T, StaticMarker> for T {
    fn into_prop(self) -> Prop<T> {
        Prop::Static(self)
    }
}

impl<T: 'static, F: Fn() -> T + 'static> IntoProp<T, FnMarker> for F {
    fn into_prop(self) -> Prop<T> {
        Prop::Dynamic(Rc::new(self))
    }
}

impl<T: 'static> IntoProp<T, ReactiveMarker> for Prop<T> {
    fn into_prop(self) -> Prop<T> {
        self
    }
}

impl<T: Clone + 'static> IntoProp<T, ReactiveMarker> for Signal<T> {
    fn into_prop(self) -> Prop<T> {
        Prop::Dynamic(Rc::new(move || self.get()))
    }
}

impl<T: Clone + 'static> IntoProp<T, ReactiveMarker> for ReadSignal<T> {
    fn into_prop(self) -> Prop<T> {
        Prop::Dynamic(Rc::new(move || self.get()))
    }
}

impl<T: Clone + 'static> IntoProp<T, ReactiveMarker> for Memo<T> {
    fn into_prop(self) -> Prop<T> {
        Prop::Dynamic(Rc::new(move || self.get()))
    }
}
