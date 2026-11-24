//! The reactive graph. One per thread, accessed through a thread-local.
//!
//! Update algorithm (push-pull, glitch-free):
//! - Writing a signal marks its direct subscribers `Dirty` and everything
//!   further down `Check`. Effects reached this way are queued.
//! - Flushing runs queued effects. Before a node runs, `update` checks its
//!   `Check` sources: a memo recomputes only if one of its own sources really
//!   changed, and a memo whose new value equals the old one does not dirty
//!   its subscribers. So each node runs at most once per change, and only if
//!   an input actually changed.
//!
//! The runtime is never borrowed while user code runs, so user code can read
//! and write signals freely.

use std::any::Any;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use slotmap::{SlotMap, new_key_type};

new_key_type! {
    pub(crate) struct NodeId;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum State {
    Clean,
    /// A transitive source may have changed: check sources before running.
    Check,
    /// A direct source changed: must run.
    Dirty,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Signal,
    Memo,
    Effect,
    Root,
}

/// A memo or effect body. Returns true if the node's value changed.
pub(crate) trait Computation {
    fn run(&self) -> bool;
}

struct Node {
    kind: Kind,
    state: State,
    /// `Rc<RefCell<T>>` for signals, `Rc<RefCell<Option<T>>>` for memos.
    value: Option<Rc<dyn Any>>,
    compute: Option<Rc<dyn Computation>>,
    sources: Vec<NodeId>,
    subscribers: Vec<NodeId>,
    owner: Option<NodeId>,
    /// Nodes created while this one ran. Disposed before it reruns.
    owned: Vec<NodeId>,
    cleanups: Vec<Box<dyn FnOnce()>>,
}

#[derive(Default)]
struct Runtime {
    nodes: SlotMap<NodeId, Node>,
    /// Node whose reads are being tracked.
    observer: Option<NodeId>,
    /// Node that owns newly created nodes.
    owner: Option<NodeId>,
    batch_depth: u32,
    pending: VecDeque<NodeId>,
    flushing: bool,
}

thread_local! {
    static RUNTIME: RefCell<Runtime> = RefCell::new(Runtime::default());
}

fn with_rt<R>(f: impl FnOnce(&mut Runtime) -> R) -> R {
    RUNTIME.with(|rt| f(&mut rt.borrow_mut()))
}

pub(crate) fn create_node(
    kind: Kind,
    value: Option<Rc<dyn Any>>,
    compute: Option<Rc<dyn Computation>>,
) -> NodeId {
    with_rt(|rt| {
        let owner = rt.owner;
        let state = if compute.is_some() { State::Dirty } else { State::Clean };
        let id = rt.nodes.insert(Node {
            kind,
            state,
            value,
            compute,
            sources: Vec::new(),
            subscribers: Vec::new(),
            owner,
            owned: Vec::new(),
            cleanups: Vec::new(),
        });
        if let Some(owner) = owner.and_then(|o| rt.nodes.get_mut(o)) {
            owner.owned.push(id);
        }
        id
    })
}

pub(crate) fn exists(id: NodeId) -> bool {
    with_rt(|rt| rt.nodes.contains_key(id))
}

/// Records `id` as a source of the current observer.
fn track(id: NodeId) {
    with_rt(|rt| {
        let Some(observer) = rt.observer.filter(|o| *o != id) else { return };
        let Some(obs) = rt.nodes.get_mut(observer) else { return };
        if obs.sources.contains(&id) {
            return;
        }
        obs.sources.push(id);
        if let Some(source) = rt.nodes.get_mut(id) {
            source.subscribers.push(observer);
        }
    });
}

/// Tracked read: subscribes the observer, brings memos up to date.
pub(crate) fn read(id: NodeId) -> Option<Rc<dyn Any>> {
    // Update before subscribing: a memo computing for the first time reports
    // "changed", which would otherwise mark the reader dirty mid-run.
    let value = read_untracked(id);
    track(id);
    value
}

pub(crate) fn read_untracked(id: NodeId) -> Option<Rc<dyn Any>> {
    let kind = with_rt(|rt| rt.nodes.get(id).map(|n| n.kind))?;
    if kind == Kind::Memo {
        update(id);
    }
    with_rt(|rt| rt.nodes.get(id).and_then(|n| n.value.clone()))
}

/// The signal `id` was written: mark dependants and flush unless batching.
pub(crate) fn notify(id: NodeId) {
    let flush_now = with_rt(|rt| {
        let subscribers = rt.nodes.get(id).map(|n| n.subscribers.clone()).unwrap_or_default();
        for sub in subscribers {
            mark(rt, sub, State::Dirty);
        }
        rt.batch_depth == 0 && !rt.flushing
    });
    if flush_now {
        flush();
    }
}

fn mark(rt: &mut Runtime, id: NodeId, state: State) {
    let Some(node) = rt.nodes.get_mut(id) else { return };
    if node.state >= state {
        return;
    }
    let was_clean = node.state == State::Clean;
    node.state = state;
    match node.kind {
        Kind::Effect if was_clean => rt.pending.push_back(id),
        Kind::Memo => {
            for sub in node.subscribers.clone() {
                mark(rt, sub, State::Check);
            }
        }
        _ => {}
    }
}

fn state_of(id: NodeId) -> Option<State> {
    with_rt(|rt| rt.nodes.get(id).map(|n| n.state))
}

/// Runs `id` if, and only if, one of its inputs really changed.
pub(crate) fn update(id: NodeId) {
    let Some((state, sources)) = with_rt(|rt| {
        rt.nodes.get(id).map(|n| {
            let sources = if n.state == State::Check { n.sources.clone() } else { Vec::new() };
            (n.state, sources)
        })
    }) else {
        return;
    };

    match state {
        State::Clean => return,
        State::Check => {
            for source in sources {
                let is_memo = with_rt(|rt| rt.nodes.get(source).is_some_and(|n| n.kind == Kind::Memo));
                if is_memo {
                    update(source);
                }
                if state_of(id) == Some(State::Dirty) {
                    break;
                }
            }
        }
        State::Dirty => {}
    }

    if state_of(id) == Some(State::Dirty) {
        run(id);
    } else {
        with_rt(|rt| {
            if let Some(n) = rt.nodes.get_mut(id) {
                n.state = State::Clean;
            }
        });
    }
}

/// Restores the observer and owner when a computation ends, even on panic.
struct Scope {
    observer: Option<NodeId>,
    owner: Option<NodeId>,
}

impl Scope {
    fn enter(observer: Option<NodeId>, owner: Option<NodeId>) -> Self {
        with_rt(|rt| Self {
            observer: std::mem::replace(&mut rt.observer, observer),
            owner: std::mem::replace(&mut rt.owner, owner),
        })
    }
}

impl Drop for Scope {
    fn drop(&mut self) {
        with_rt(|rt| {
            rt.observer = self.observer;
            rt.owner = self.owner;
        });
    }
}

fn run(id: NodeId) {
    let Some(compute) = with_rt(|rt| {
        let node = rt.nodes.get_mut(id)?;
        node.state = State::Clean;
        node.compute.clone()
    }) else {
        return;
    };

    // Children and subscriptions are rebuilt on every run, so branches that
    // are no longer taken stop tracking their signals.
    dispose_children(id);
    unsubscribe(id);

    let changed = {
        let _scope = Scope::enter(Some(id), Some(id));
        compute.run()
    };

    if changed {
        with_rt(|rt| {
            let subscribers = rt.nodes.get(id).map(|n| n.subscribers.clone()).unwrap_or_default();
            for sub in subscribers {
                mark(rt, sub, State::Dirty);
            }
        });
    }
}

/// Resets `flushing` even if an effect panics.
struct FlushGuard;

impl Drop for FlushGuard {
    fn drop(&mut self) {
        with_rt(|rt| rt.flushing = false);
    }
}

/// Runs queued effects until none are left.
pub(crate) fn flush() {
    if with_rt(|rt| std::mem::replace(&mut rt.flushing, true)) {
        return; // the running flush picks up new work
    }
    let _guard = FlushGuard;
    while let Some(effect) = with_rt(|rt| rt.pending.pop_front()) {
        update(effect);
    }
}

struct BatchGuard;

impl Drop for BatchGuard {
    fn drop(&mut self) {
        with_rt(|rt| rt.batch_depth -= 1);
    }
}

pub(crate) fn batch<R>(f: impl FnOnce() -> R) -> R {
    with_rt(|rt| rt.batch_depth += 1);
    let result = {
        let _guard = BatchGuard;
        f()
    };
    if with_rt(|rt| rt.batch_depth == 0 && !rt.flushing) {
        flush();
    }
    result
}

pub(crate) fn untrack<R>(f: impl FnOnce() -> R) -> R {
    let owner = with_rt(|rt| rt.owner);
    let _scope = Scope::enter(None, owner);
    f()
}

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
fn dispose_children(id: NodeId) {
    let Some((owned, cleanups)) = with_rt(|rt| {
        let node = rt.nodes.get_mut(id)?;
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
            if let Some(s) = rt.nodes.get_mut(*sub) {
                s.sources.retain(|source| *source != id);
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

#[cfg(test)]
pub(crate) fn node_count() -> usize {
    with_rt(|rt| rt.nodes.len())
}
