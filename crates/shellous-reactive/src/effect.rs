use std::cell::RefCell;
use std::rc::Rc;

use crate::runtime::{self, Computation, Kind, NodeId};

/// Handle to a running effect.
#[derive(Debug, Clone, Copy)]
pub struct Effect {
    id: NodeId,
}

struct EffectComputation<F> {
    f: RefCell<F>,
}

impl<F: FnMut()> Computation for EffectComputation<F> {
    fn run(&self) -> bool {
        let mut f = self
            .f
            .try_borrow_mut()
            .unwrap_or_else(|_| panic!("effect reran while still running"));
        f();
        true
    }
}

/// Runs `f` now, then again whenever a signal or memo it read changes.
///
/// Dependencies are re-collected on every run, so only signals read in the
/// last run count. Nodes and cleanups created inside `f` belong to that run
/// and are disposed before the next one.
///
/// Effects are where reactive state meets the outside world: in shellous they
/// write widget properties.
pub fn effect(f: impl FnMut() + 'static) -> Effect {
    let compute: Rc<dyn Computation> = Rc::new(EffectComputation { f: RefCell::new(f) });
    let id = runtime::create_node(Kind::Effect, None, Some(compute));
    // Batched, so writes made by the first run queue reruns instead of
    // re-entering this effect.
    runtime::batch(|| runtime::update(id));
    Effect { id }
}

impl Effect {
    /// Stops the effect and disposes what it owns.
    pub fn dispose(self) {
        runtime::dispose(self.id);
    }

    pub fn is_alive(&self) -> bool {
        runtime::exists(self.id)
    }
}
