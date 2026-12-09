use std::fmt;

use crate::Signal;

/// A plain value behind a `Copy` handle: what a [`Signal`] is without the
/// reactivity. Reading it never subscribes, and nothing is notified.
///
/// For data closures share but that never drives an update: a service's
/// connection, a list read once when a view is built. Like a signal, it
/// belongs to the current owner and is disposed with it.
///
/// Reading a disposed value panics.
pub struct StoredValue<T: 'static>(Signal<T>);

impl<T: 'static> StoredValue<T> {
    /// Stores `value`, owned by the current owner (if any).
    pub fn new(value: T) -> Self {
        Self(crate::signal(value))
    }

    /// Borrows the value.
    pub fn with<R>(&self, f: impl FnOnce(&T) -> R) -> R {
        self.0.with_untracked(f)
    }

    /// Clones the value.
    pub fn get(&self) -> T
    where
        T: Clone,
    {
        self.0.get_untracked()
    }

    /// False once the value's owner was disposed.
    pub fn is_alive(&self) -> bool {
        self.0.is_alive()
    }
}

impl<T: 'static> Clone for StoredValue<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T: 'static> Copy for StoredValue<T> {}

impl<T: 'static> fmt::Debug for StoredValue<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("StoredValue").finish_non_exhaustive()
    }
}
