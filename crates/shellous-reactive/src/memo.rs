use std::any::Any;
use std::cell::RefCell;
use std::fmt;
use std::marker::PhantomData;
use std::rc::Rc;

use crate::runtime::{self, Computation, Kind, NodeId};
use crate::signal::downcast;

/// A cached derived value.
///
/// Computed lazily on first read, then recomputed only when a source really
/// changed and something reads it. If the new value equals the old one,
/// subscribers do not rerun. Use it to cut work: e.g. a memo of
/// `workspaces.len()` keeps a counter widget still when only window titles change.
pub struct Memo<T: 'static> {
    id: NodeId,
    ty: PhantomData<fn() -> T>,
}

struct MemoComputation<T, F> {
    value: Rc<RefCell<Option<T>>>,
    f: RefCell<F>,
}

impl<T: PartialEq, F: FnMut() -> T> Computation for MemoComputation<T, F> {
    fn run(&self) -> bool {
        let new = {
            let mut f = self
                .f
                .try_borrow_mut()
                .unwrap_or_else(|_| panic!("memo read itself while computing (dependency cycle)"));
            f()
        };
        let mut value = self.value.borrow_mut();
        if value.as_ref() == Some(&new) {
            false
        } else {
            *value = Some(new);
            true
        }
    }
}

/// Creates a memo owned by the current owner (if any).
///
/// `f` should only read signals. Writing signals inside a memo is not supported.
pub fn memo<T: PartialEq + 'static>(f: impl FnMut() -> T + 'static) -> Memo<T> {
    let value = Rc::new(RefCell::new(None::<T>));
    let compute: Rc<dyn Computation> =
        Rc::new(MemoComputation { value: Rc::clone(&value), f: RefCell::new(f) });
    let value: Rc<dyn Any> = value;
    Memo { id: runtime::create_node(Kind::Memo, Some(value), Some(compute)), ty: PhantomData }
}

impl<T: 'static> Memo<T> {
    fn cell(&self, tracked: bool) -> Rc<RefCell<Option<T>>> {
        let value = if tracked { runtime::read(self.id) } else { runtime::read_untracked(self.id) };
        downcast(value, "memo")
    }

    /// Borrows the current value. Tracked.
    pub fn with<R>(&self, f: impl FnOnce(&T) -> R) -> R {
        let cell = self.cell(true);
        let value = cell.borrow();
        f(value.as_ref().expect("memo is computed before it is read"))
    }

    pub fn with_untracked<R>(&self, f: impl FnOnce(&T) -> R) -> R {
        let cell = self.cell(false);
        let value = cell.borrow();
        f(value.as_ref().expect("memo is computed before it is read"))
    }

    /// Clones the current value. Tracked.
    pub fn get(&self) -> T
    where
        T: Clone,
    {
        self.with(T::clone)
    }

    pub fn get_untracked(&self) -> T
    where
        T: Clone,
    {
        self.with_untracked(T::clone)
    }

    /// Calls `f` with the value now and after every change, untracked. See
    /// [`Signal::subscribe`](crate::Signal::subscribe).
    pub fn subscribe(&self, mut f: impl FnMut(&T) + 'static) -> crate::Binding {
        let source = *self;
        crate::binding::subscribe(self.id, move || source.with_untracked(&mut f))
    }

    pub fn is_alive(&self) -> bool {
        runtime::exists(self.id)
    }

    pub fn dispose(self) {
        runtime::dispose(self.id);
    }
}

impl<T: 'static> Clone for Memo<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T: 'static> Copy for Memo<T> {}

impl<T: 'static> fmt::Debug for Memo<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Memo").field(&self.id).finish()
    }
}
