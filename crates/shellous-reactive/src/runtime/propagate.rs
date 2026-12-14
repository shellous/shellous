//! Propagating changes: marking dependants, running only what really
//! changed, flushing queued effects, and batching writes.

use super::owner::dispose_children;
use super::track::{Scope, TrackGuard, begin_tracking};
use super::{Kind, NodeId, Runtime, State, with_rt};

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
