use std::cell::RefCell;
use std::rc::Rc;

use crate::runtime::{self, Computation, NodeId};

/// Handle to a [`subscribe`](crate::Signal::subscribe) callback.
///
/// Owned by the owner that was current when it was created; disposed with it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Binding {
    id: NodeId,
}

struct Call<F>(RefCell<F>);

impl<F: FnMut()> Computation for Call<F> {
    fn run(&self) -> bool {
        let mut f =
            self.0.try_borrow_mut().unwrap_or_else(|_| panic!("binding reran while still running"));
        f();
        false
    }
}

/// Subscribes `call` to `source` for life and runs it once now.
pub(crate) fn subscribe(source: NodeId, call: impl FnMut() + 'static) -> Binding {
    let compute: Rc<dyn Computation> = Rc::new(Call(RefCell::new(call)));
    // Bring a memo up to date before subscribing: its first computation
    // reports "changed", which would otherwise queue a second call.
    runtime::read_untracked(source);
    let id = runtime::create_binding(source, Rc::clone(&compute));
    // The first call reads the current value; it must not track into
    // whatever computation happens to be running.
    runtime::untrack(|| compute.run());
    Binding { id }
}

impl Binding {
    /// Stops the callback now instead of with its owner.
    pub fn dispose(self) {
        runtime::dispose(self.id);
    }

    pub fn is_alive(&self) -> bool {
        runtime::exists(self.id)
    }
}

/// Live graph nodes by kind, and how many memo/effect/binding runs happened.
/// For profiling and for tests that check what a feature costs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GraphStats {
    pub signals: usize,
    pub memos: usize,
    pub effects: usize,
    pub observers: usize,
    pub bindings: usize,
    pub roots: usize,
    /// Memo, effect and binding runs since the thread started.
    pub runs: u64,
}

/// Snapshot of this thread's reactive graph.
pub fn graph_stats() -> GraphStats {
    runtime::stats()
}
