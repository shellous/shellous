//! Collecting the reads of a running node, by position, and the scopes
//! that set who is tracking and who owns new nodes.

use std::any::Any;
use std::rc::Rc;

use super::owner::dispose_children;
use super::{Kind, Node, NodeId, State, update, with_rt};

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

        let Node { sources, cursor, diverged, .. } = obs;

        if diverged.is_none() && sources.get(*cursor) == Some(&id) {
            *cursor += 1;
            return;
        }
        if sources[..*cursor].contains(&id) {
            return;
        }
        let diverged = diverged.get_or_insert_with(Vec::new);
        if diverged.contains(&id) {
            return;
        }
        diverged.push(id);

        // Subscribe now, not at the end of the run: a write later in this
        // run (e.g. an effect bumping its own dependency) must see the edge.
        let already = sources[*cursor..].contains(&id);
        if !already && let Some(source) = rt.nodes.get_mut(id) {
            source.subscribers.push(observer);
        }
    });
}

/// Starts collecting the reads of `id`.
pub(super) fn begin_tracking(id: NodeId) {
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

/// Restores the observer, owner and reader when a computation ends, even on
/// panic. The reader is cleared inside: the computation does its own reads.
pub(super) struct Scope {
    observer: Option<NodeId>,
    owner: Option<NodeId>,
    reader: Option<NodeId>,
}

impl Scope {
    pub(super) fn enter(observer: Option<NodeId>, owner: Option<NodeId>) -> Self {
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
pub(super) struct TrackGuard(pub(super) NodeId);

impl Drop for TrackGuard {
    fn drop(&mut self) {
        finish_tracking(self.0);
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

pub(crate) fn untrack<R>(f: impl FnOnce() -> R) -> R {
    let owner = with_rt(|rt| rt.owner);
    let _scope = Scope::enter(None, owner);
    f()
}
