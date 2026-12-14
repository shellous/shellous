//! The reactive graph. One per thread, accessed through a thread-local.
//!
//! Update algorithm (push-pull, glitch-free):
//! - Writing a signal marks its direct subscribers `Dirty` and everything
//!   further down `Check`. Effects and observers reached this way are queued.
//! - Flushing runs queued nodes. Before a node runs, `update` checks its
//!   `Check` sources: a memo recomputes only if one of its own sources really
//!   changed, and a memo whose new value equals the old one does not dirty
//!   its subscribers. So each node runs at most once per change, and only if
//!   an input actually changed.
//!
//! Dependencies are re-collected on every run, but by position: a read that
//! matches the source recorded at the same position last run only advances a
//! cursor. Edges change only when the set of sources really changes, so the
//! common case (same reads every run) touches no subscriber lists at all.
//!
//! The runtime is never borrowed while user code runs, so user code can read
//! and write signals freely.

mod owner; // ownership, cleanups and disposal
mod propagate; // marking dependants, running what changed, batches
mod track; // collecting the reads of a running node

use std::any::Any;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use slotmap::{SlotMap, new_key_type};

pub(crate) use owner::{current_owner, dispose, on_cleanup, with_owner};
pub(crate) use propagate::{batch, notify, update};
pub(crate) use track::{read, read_untracked, track_observer, untrack};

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
    /// Tracks reads made in [`track`], and calls its computation (a
    /// notification, not a rerun) when one of them changes.
    Observer,
    /// Subscribed to exactly one source for life. Runs its callback with no
    /// tracking, so a change costs one call and never touches edges.
    Binding,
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
    /// While tracking: how many of `sources` were read again, in order.
    cursor: usize,
    /// While tracking: reads that did not match `sources` at `cursor`.
    /// `None` until the first mismatch, so a stable run never allocates.
    diverged: Option<Vec<NodeId>>,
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
    /// Node reading a memo right now (see `read`). Not dirtied by that memo.
    reader: Option<NodeId>,
    /// Reused work list for marking, so writes do not allocate.
    mark_stack: Vec<(NodeId, State)>,
    /// Memo, effect and binding runs so far, for cost checks.
    runs: u64,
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
        let state = match kind {
            Kind::Memo | Kind::Effect => State::Dirty,
            _ => State::Clean,
        };
        let id = rt.nodes.insert(Node {
            kind,
            state,
            value,
            compute,
            sources: Vec::new(),
            subscribers: Vec::new(),
            cursor: 0,
            diverged: None,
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

/// Creates a binding subscribed to `source` for life. The caller runs the
/// callback once itself for the initial value.
pub(crate) fn create_binding(source: NodeId, compute: Rc<dyn Computation>) -> NodeId {
    let id = create_node(Kind::Binding, None, Some(compute));
    with_rt(|rt| {
        if let Some(s) = rt.nodes.get_mut(source) {
            s.subscribers.push(id);
        }
        if let Some(b) = rt.nodes.get_mut(id) {
            b.sources.push(source);
        }
    });
    id
}

/// Counts of live nodes by kind, and runs so far. See [`crate::graph_stats`].
pub(crate) fn stats() -> crate::GraphStats {
    with_rt(|rt| {
        let mut s = crate::GraphStats { runs: rt.runs, ..crate::GraphStats::default() };
        for node in rt.nodes.values() {
            match node.kind {
                Kind::Signal => s.signals += 1,
                Kind::Memo => s.memos += 1,
                Kind::Effect => s.effects += 1,
                Kind::Observer => s.observers += 1,
                Kind::Binding => s.bindings += 1,
                Kind::Root => s.roots += 1,
            }
        }
        s
    })
}

pub(crate) fn exists(id: NodeId) -> bool {
    with_rt(|rt| rt.nodes.contains_key(id))
}

#[cfg(test)]
pub(crate) fn node_count() -> usize {
    with_rt(|rt| rt.nodes.len())
}

/// Total edges, counted from both ends. Equal counts mean consistent edges.
#[cfg(test)]
pub(crate) fn edge_counts() -> (usize, usize) {
    with_rt(|rt| {
        let sources = rt.nodes.values().map(|n| n.sources.len()).sum();
        let subscribers = rt.nodes.values().map(|n| n.subscribers.len()).sum();
        (sources, subscribers)
    })
}
