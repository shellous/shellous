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

/// Records `id` as a source of the current observer.
fn track(id: NodeId) {
    with_rt(|rt| {
        let Some(observer) = rt.observer.filter(|o| *o != id) else { return };
        let Some(obs) = rt.nodes.get_mut(observer) else { return };

        if obs.diverged.is_none() {
            if obs.sources.get(obs.cursor) == Some(&id) {
                obs.cursor += 1;
                return;
            }
            if obs.sources[..obs.cursor].contains(&id) {
                return; // read twice this run
            }
            obs.diverged = Some(Vec::new());
        }

        let cursor = obs.cursor;
        let Node { sources, diverged: Some(diverged), .. } = obs else { unreachable!() };
        if sources[..cursor].contains(&id) || diverged.contains(&id) {
            return;
        }
        diverged.push(id);
        // Subscribe now, not at the end of the run: a write later in this
        // run (e.g. an effect bumping its own dependency) must see the edge.
        let already = sources[cursor..].contains(&id);
        if !already && let Some(source) = rt.nodes.get_mut(id) {
            source.subscribers.push(observer);
        }
    });
}

/// Starts collecting the reads of `id`.
fn begin_tracking(id: NodeId) {
    with_rt(|rt| {
        if let Some(node) = rt.nodes.get_mut(id) {
            node.cursor = 0;
            node.diverged = None;
        }
    });
}

/// Ends a tracked run: keeps the matched prefix of `sources`, and updates
/// subscriber lists only for sources that were dropped or added.
fn finish_tracking(id: NodeId) {
    with_rt(|rt| {
        let Some(node) = rt.nodes.get_mut(id) else { return };
        let cursor = node.cursor.min(node.sources.len());
        let mut added = node.diverged.take().unwrap_or_default();
        let stale = node.sources.split_off(cursor);

        for &old in &stale {
            if !added.contains(&old)
                && let Some(s) = rt.nodes.get_mut(old)
            {
                s.subscribers.retain(|sub| *sub != id);
            }
        }
        // Added sources subscribed in `track`. Sources that vanished mid-run (disposed) must not be recorded.
        added.retain(|s| rt.nodes.contains_key(*s));
        rt.nodes[id].sources.extend(added);
    });
}

/// Tracked read: subscribes the observer, brings memos up to date.
pub(crate) fn read(id: NodeId) -> Option<Rc<dyn Any>> {
    // While a memo updates for this read, its change must not dirty the
    // reader: the reader is about to see the new value.
    let previous = with_rt(|rt| std::mem::replace(&mut rt.reader, rt.observer));
    let value = read_untracked(id);
    with_rt(|rt| rt.reader = previous);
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
        mark_subscribers(rt, id, State::Dirty, None);
        rt.batch_depth == 0 && !rt.flushing
    });
    if flush_now {
        flush();
    }
}

/// Marks the subscribers of `id` with `state`, and everything below them
/// `Check`. Queues effects and observers that were clean.
fn mark_subscribers(rt: &mut Runtime, id: NodeId, state: State, skip: Option<NodeId>) {
    let Runtime { nodes, mark_stack, pending, .. } = rt;
    let Some(node) = nodes.get(id) else { return };
    // Pushed in reverse so nodes are visited, and effects queued, in
    // subscription order.
    mark_stack
        .extend(node.subscribers.iter().rev().filter(|&&s| Some(s) != skip).map(|&s| (s, state)));

    while let Some((id, state)) = mark_stack.pop() {
        let Some(node) = nodes.get_mut(id) else { continue };
        if node.state >= state {
            continue;
        }
        let was_clean = node.state == State::Clean;
        node.state = state;
        match node.kind {
            Kind::Effect | Kind::Observer | Kind::Binding if was_clean => pending.push_back(id),
            Kind::Memo => {
                mark_stack.extend(node.subscribers.iter().rev().map(|&s| (s, State::Check)))
            }
            _ => {}
        }
    }
}

fn state_of(id: NodeId) -> Option<State> {
    with_rt(|rt| rt.nodes.get(id).map(|n| n.state))
}

/// Runs `id` if, and only if, one of its inputs really changed.
pub(crate) fn update(id: NodeId) {
    // Only the memo being read skips its reader, not the sources it checks.
    let reader = with_rt(|rt| rt.reader.take());
    let Some(state) = state_of(id) else { return };

    match state {
        State::Clean => return,
        State::Check => {
            // Index loop: `update(source)` may run user code, so the source
            // list is re-read each step instead of being borrowed or cloned.
            let mut i = 0;
            while let Some((source, is_memo)) = with_rt(|rt| {
                let source = *rt.nodes.get(id)?.sources.get(i)?;
                Some((source, rt.nodes.get(source).is_some_and(|n| n.kind == Kind::Memo)))
            }) {
                if is_memo {
                    update(source);
                }
                if state_of(id) == Some(State::Dirty) {
                    break;
                }
                i += 1;
            }
        }
        State::Dirty => {}
    }

    if state_of(id) == Some(State::Dirty) {
        run(id, reader);
    } else {
        with_rt(|rt| {
            if let Some(n) = rt.nodes.get_mut(id) {
                n.state = State::Clean;
            }
        });
    }
}

/// Restores the observer, owner and reader when a computation ends, even on
/// panic. The reader is cleared inside: the computation does its own reads.
struct Scope {
    observer: Option<NodeId>,
    owner: Option<NodeId>,
    reader: Option<NodeId>,
}

impl Scope {
    fn enter(observer: Option<NodeId>, owner: Option<NodeId>) -> Self {
        with_rt(|rt| Self {
            observer: std::mem::replace(&mut rt.observer, observer),
            owner: std::mem::replace(&mut rt.owner, owner),
            reader: rt.reader.take(),
        })
    }
}

impl Drop for Scope {
    fn drop(&mut self) {
        with_rt(|rt| {
            rt.observer = self.observer;
            rt.owner = self.owner;
            rt.reader = self.reader;
        });
    }
}

/// Ends tracking even if the tracked code panics, so sources stay consistent.
struct TrackGuard(NodeId);

impl Drop for TrackGuard {
    fn drop(&mut self) {
        finish_tracking(self.0);
    }
}

/// `skip` is the node whose read triggered this run (see `read`).
fn run(id: NodeId, skip: Option<NodeId>) {
    let Some((kind, compute)) = with_rt(|rt| {
        let node = rt.nodes.get_mut(id)?;
        node.state = State::Clean;
        Some((node.kind, node.compute.clone()?))
    }) else {
        return;
    };

    // A binding's one source never changes: call it untracked, with no
    // children to dispose and no edges to re-collect.
    if kind == Kind::Binding {
        with_rt(|rt| rt.runs += 1);
        let _scope = Scope::enter(None, None);
        compute.run();
        return;
    }

    // An observer is told, not rerun: its sources stay until the next
    // `track`. It stays `Dirty` until then, so it is told only once.
    if kind == Kind::Observer {
        compute.run();
        with_rt(|rt| {
            if let Some(n) = rt.nodes.get_mut(id) {
                n.state = State::Dirty;
            }
        });
        return;
    }

    with_rt(|rt| rt.runs += 1);
    // Children belong to the previous run, so they go before the next one.
    dispose_children(id);

    let changed = {
        begin_tracking(id);
        let _track = TrackGuard(id);
        let _scope = Scope::enter(Some(id), Some(id));
        compute.run()
    };

    if changed {
        with_rt(|rt| mark_subscribers(rt, id, State::Dirty, skip));
    }
}

/// Runs `f` with reads tracked as sources of the observer `id`, replacing
/// the sources from the previous call.
pub(crate) fn track_observer<R>(id: NodeId, f: impl FnOnce() -> R) -> R {
    dispose_children(id);
    with_rt(|rt| {
        if let Some(n) = rt.nodes.get_mut(id) {
            n.state = State::Clean;
        }
    });
    begin_tracking(id);
    let _track = TrackGuard(id);
    let _scope = Scope::enter(Some(id), Some(id));
    f()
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
    // Effects may be flushed from inside tracked code: do not track into it.
    let _scope = Scope::enter(None, None);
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
