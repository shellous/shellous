use std::any::Any;
use std::cell::RefCell;
use std::fmt;
use std::marker::PhantomData;
use std::rc::Rc;

use crate::Binding;
use crate::runtime::{self, Kind, NodeId};

/// A reactive value. `Copy`, so closures can capture it by value.
///
/// Reading inside an [`effect`](crate::effect) or [`memo`](crate::memo)
/// subscribes it; writing reruns what subscribed.
///
/// Reading or writing a disposed signal panics.
pub struct Signal<T: 'static> {
    id: NodeId,
    ty: PhantomData<fn() -> T>,
}

/// Creates a signal owned by the current owner (if any).
pub fn signal<T: 'static>(value: T) -> Signal<T> {
    let value: Rc<dyn Any> = Rc::new(RefCell::new(value));
    Signal { id: runtime::create_node(Kind::Signal, Some(value), None), ty: PhantomData }
}

pub(crate) fn downcast<T: 'static>(value: Option<Rc<dyn Any>>, what: &str) -> Rc<T> {
    let value = value.unwrap_or_else(|| panic!("{what} was used after being disposed"));
    value.downcast::<T>().unwrap_or_else(|_| unreachable!("{what} holds a value of another type"))
}

impl<T: 'static> Signal<T> {
    fn cell(&self, tracked: bool) -> Rc<RefCell<T>> {
        let value = if tracked { runtime::read(self.id) } else { runtime::read_untracked(self.id) };
        downcast(value, "signal")
    }

    /// Borrows the value. Tracked.
    ///
    /// Do not write this signal inside `f`: that panics (`RefCell` borrow).
    pub fn with<R>(&self, f: impl FnOnce(&T) -> R) -> R {
        f(&self.cell(true).borrow())
    }

    /// Borrows the value without subscribing.
    pub fn with_untracked<R>(&self, f: impl FnOnce(&T) -> R) -> R {
        f(&self.cell(false).borrow())
    }

    /// Clones the value. Tracked.
    pub fn get(&self) -> T
    where
        T: Clone,
    {
        self.with(T::clone)
    }

    /// Clones the value without subscribing.
    pub fn get_untracked(&self) -> T
    where
        T: Clone,
    {
        self.with_untracked(T::clone)
    }

    /// Replaces the value and notifies subscribers, even if it is equal.
    pub fn set(&self, value: T) {
        self.update(|v| *v = value);
    }

    /// Replaces the value and notifies subscribers only if it changed.
    /// Returns true if it changed.
    pub fn set_if_changed(&self, value: T) -> bool
    where
        T: PartialEq,
    {
        let changed = {
            let cell = self.cell(false);
            let mut current = cell.borrow_mut();
            if *current == value {
                false
            } else {
                *current = value;
                true
            }
        };
        if changed {
            runtime::notify(self.id);
        }
        changed
    }

    /// Mutates the value in place and notifies subscribers.
    pub fn update(&self, f: impl FnOnce(&mut T)) {
        f(&mut self.cell(false).borrow_mut());
        runtime::notify(self.id);
    }

    /// A handle that can only read.
    /// Calls `f` with the value now and after every change, untracked.
    ///
    /// Cheaper than an [`effect`](crate::effect) that reads this signal:
    /// the dependency is fixed, so a change is one call with no dependency
    /// bookkeeping. Owned by the current owner.
    pub fn subscribe(&self, mut f: impl FnMut(&T) + 'static) -> Binding {
        let source = *self;
        crate::binding::subscribe(self.id, move || source.with_untracked(&mut f))
    }

    pub fn read_only(&self) -> ReadSignal<T> {
        ReadSignal { inner: *self }
    }

    /// False once the signal's owner was disposed.
    pub fn is_alive(&self) -> bool {
        runtime::exists(self.id)
    }

    /// Removes the signal now instead of with its owner.
    pub fn dispose(self) {
        runtime::dispose(self.id);
    }
}

impl Signal<bool> {
    /// Flips the value and notifies subscribers.
    pub fn toggle(&self) {
        self.update(|v| *v = !*v);
    }
}

impl<T: 'static> Clone for Signal<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T: 'static> Copy for Signal<T> {}

impl<T: 'static> fmt::Debug for Signal<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Signal").field(&self.id).finish()
    }
}

/// Read-only view of a [`Signal`].
pub struct ReadSignal<T: 'static> {
    inner: Signal<T>,
}

impl<T: 'static> ReadSignal<T> {
    /// See [`Signal::subscribe`].
    pub fn subscribe(&self, f: impl FnMut(&T) + 'static) -> Binding {
        self.inner.subscribe(f)
    }

    /// Borrows the value. Tracked.
    pub fn with<R>(&self, f: impl FnOnce(&T) -> R) -> R {
        self.inner.with(f)
    }

    pub fn with_untracked<R>(&self, f: impl FnOnce(&T) -> R) -> R {
        self.inner.with_untracked(f)
    }

    /// Clones the value. Tracked.
    pub fn get(&self) -> T
    where
        T: Clone,
    {
        self.inner.get()
    }

    pub fn get_untracked(&self) -> T
    where
        T: Clone,
    {
        self.inner.get_untracked()
    }

    pub fn is_alive(&self) -> bool {
        self.inner.is_alive()
    }
}

impl<T: 'static> Clone for ReadSignal<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T: 'static> Copy for ReadSignal<T> {}

impl<T: 'static> fmt::Debug for ReadSignal<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("ReadSignal").field(&self.inner.id).finish()
    }
}

impl<T: 'static> From<Signal<T>> for ReadSignal<T> {
    fn from(signal: Signal<T>) -> Self {
        signal.read_only()
    }
}
