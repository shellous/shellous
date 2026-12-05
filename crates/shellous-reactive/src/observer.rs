use std::rc::Rc;

use crate::runtime::{self, Computation, Kind, NodeId};

/// Tracks the signals read inside [`Observer::track`] and calls a callback
/// when one of them changes. Unlike an [`effect`](crate::effect), the tracked
/// code is not rerun: the owner decides when to run it again.
///
/// This is how non-`'static` work joins the graph. A renderer draws a surface
/// inside `track`, and the callback schedules a redraw:
///
/// ```
/// use std::{cell::Cell, rc::Rc};
/// use shellous_reactive::{Observer, signal};
///
/// let color = signal(0x1e1e2e);
/// let needs_redraw = Rc::new(Cell::new(false));
/// let observer = Observer::new({
///     let needs_redraw = needs_redraw.clone();
///     move || needs_redraw.set(true)
/// });
///
/// observer.track(|| color.get()); // "draw"
/// color.set(0x45475a);
/// assert!(needs_redraw.get());
/// ```
///
/// The callback runs at most once per change, after memos settled, and only
/// if a value that was read really changed. Observers are not owned by the
/// current owner: call [`Observer::dispose`] when done.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Observer {
    id: NodeId,
}

struct Notify<F>(F);

impl<F: Fn()> Computation for Notify<F> {
    fn run(&self) -> bool {
        (self.0)();
        false
    }
}

impl Observer {
    /// Creates an observer that calls `on_change` when a tracked value changes.
    pub fn new(on_change: impl Fn() + 'static) -> Self {
        let compute: Rc<dyn Computation> = Rc::new(Notify(on_change));
        let id =
            runtime::with_owner(None, || runtime::create_node(Kind::Observer, None, Some(compute)));
        Self { id }
    }

    /// Runs `f`, recording what it reads. Replaces what earlier calls recorded.
    /// Nodes created inside `f` are owned by the observer until the next call.
    pub fn track<R>(&self, f: impl FnOnce() -> R) -> R {
        runtime::track_observer(self.id, f)
    }

    /// Stops observing and disposes what the last `track` created.
    pub fn dispose(self) {
        runtime::dispose(self.id);
    }

    pub fn is_alive(&self) -> bool {
        runtime::exists(self.id)
    }
}
