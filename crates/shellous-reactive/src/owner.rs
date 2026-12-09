use crate::runtime::{self, Kind, NodeId};

/// Owns every signal, memo and effect created inside it. Disposing it
/// disposes all of them, e.g. when a widget subtree is unmounted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Owner {
    id: NodeId,
}

/// Runs `f` inside a new owner, nested in the current one (if any): the
/// returned owner can be disposed on its own, and is disposed with its
/// parent. Without a current owner it lives until disposed.
pub fn create_root<R>(f: impl FnOnce() -> R) -> (R, Owner) {
    let id = runtime::create_node(Kind::Root, None, None);
    let result = runtime::with_owner(Some(id), f);
    (result, Owner { id })
}

/// Runs `f` with no owner: what it creates is not disposed with the current
/// scope and lives until disposed by hand, normally as long as the process.
/// For state that outlives any view, such as a service's signals.
pub fn detached<R>(f: impl FnOnce() -> R) -> R {
    runtime::with_owner(None, f)
}

impl Owner {
    /// The owner new nodes currently attach to, if any.
    pub fn current() -> Option<Self> {
        runtime::current_owner().map(|id| Self { id })
    }

    /// Runs `f` so that nodes it creates belong to this owner.
    pub fn run_in<R>(&self, f: impl FnOnce() -> R) -> R {
        runtime::with_owner(Some(self.id), f)
    }

    /// Disposes everything this owner owns, running cleanups.
    pub fn dispose(self) {
        runtime::dispose(self.id);
    }

    pub fn is_alive(&self) -> bool {
        runtime::exists(self.id)
    }
}

/// Runs `f` when the current owner reruns or is disposed.
///
/// Without an owner `f` would never run, so it is dropped and this returns false.
pub fn on_cleanup(f: impl FnOnce() + 'static) -> bool {
    runtime::on_cleanup(Box::new(f))
}

/// Defers effects until `f` returns, so many writes cause one rerun each.
pub fn batch<R>(f: impl FnOnce() -> R) -> R {
    runtime::batch(f)
}

/// Runs `f` without subscribing to what it reads.
pub fn untrack<R>(f: impl FnOnce() -> R) -> R {
    runtime::untrack(f)
}
