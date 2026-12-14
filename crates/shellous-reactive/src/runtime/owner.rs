//! Ownership: which node owns new nodes, cleanups, and disposal.

use super::track::Scope;
use super::{NodeId, with_rt};

/// Runs `f` with `owner` owning new nodes and no tracking.
pub(crate) fn with_owner<R>(owner: Option<NodeId>, f: impl FnOnce() -> R) -> R {
    let _scope = Scope::enter(None, owner);
    f()
}

pub(crate) fn current_owner() -> Option<NodeId> {
    with_rt(|rt| rt.owner)
}

/// Returns false (and drops `f`) when there is no owner to attach it to.
pub(crate) fn on_cleanup(f: Box<dyn FnOnce()>) -> bool {
    with_rt(|rt| match rt.owner.and_then(|o| rt.nodes.get_mut(o)) {
        Some(owner) => {
            owner.cleanups.push(f);
            true
        }
        None => false,
    })
}

fn unsubscribe(id: NodeId) {
    with_rt(|rt| {
        let Some(node) = rt.nodes.get_mut(id) else { return };
        for source in std::mem::take(&mut node.sources) {
            if let Some(s) = rt.nodes.get_mut(source) {
                s.subscribers.retain(|sub| *sub != id);
            }
        }
    });
}

/// Disposes owned nodes and runs cleanups, keeping `id` itself.
pub(super) fn dispose_children(id: NodeId) {
    let Some((owned, cleanups)) = with_rt(|rt| {
        let node = rt.nodes.get_mut(id)?;
        if node.owned.is_empty() && node.cleanups.is_empty() {
            return None;
        }
        Some((std::mem::take(&mut node.owned), std::mem::take(&mut node.cleanups)))
    }) else {
        return;
    };
    for child in owned {
        dispose(child);
    }
    for cleanup in cleanups {
        cleanup();
    }
}

/// Removes `id` and everything it owns from the graph.
pub(crate) fn dispose(id: NodeId) {
    dispose_children(id);
    unsubscribe(id);
    let removed = with_rt(|rt| {
        let node = rt.nodes.remove(id)?;
        for sub in &node.subscribers {
            if let Some(s) = rt.nodes.get_mut(*sub)
                && let Some(pos) = s.sources.iter().position(|source| *source == id)
            {
                s.sources.remove(pos);
                // Keep a running subscriber's cursor on the same entries.
                if pos < s.cursor {
                    s.cursor -= 1;
                }
            }
        }
        if let Some(owner) = node.owner.and_then(|o| rt.nodes.get_mut(o)) {
            owner.owned.retain(|child| *child != id);
        }
        rt.pending.retain(|p| *p != id);
        Some(node)
    });
    // Dropped outside the runtime borrow: user values may run arbitrary Drop code.
    drop(removed);
}
