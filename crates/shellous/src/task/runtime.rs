//! The loop thread's side of tasks: where results arrive, and what to call
//! with them.

use std::any::Any;
use std::cell::RefCell;
use std::sync::atomic::{AtomicU64, Ordering};

use calloop::LoopHandle;
use calloop::channel::{self, Channel, Sender};
use shellous_reactive::batch;
use slotmap::{SlotMap, new_key_type};

use super::Pool;

new_key_type! {
    /// Identifies a spawned task on its loop thread. A key is never
    /// reused for another task, even after a new [`install`].
    pub(super) struct TaskKey;
}

/// Gives each job an id no other job in the process has, ever.
pub(super) static NEXT_JOB: AtomicU64 = AtomicU64::new(0);
/// Gives each thread's [`Runtime`] an id.
pub(super) static NEXT_RUNTIME: AtomicU64 = AtomicU64::new(0);

pub(super) type Done = Box<dyn FnOnce(Box<dyn Any + Send>)>;
/// A task's key and its result, or `Err` if it panicked.
pub(super) type Message = (TaskKey, Result<Box<dyn Any + Send>, ()>);

/// A task not yet delivered or cancelled.
pub(super) struct Pending {
    pub(super) done: Done,
    /// Its job, to drop from `pool` if a new [`install`] orphans it.
    pub(super) job: u64,
    pub(super) pool: &'static Pool,
}

/// The loop thread's side: where results arrive and what to call with them.
pub(super) struct Runtime {
    pub(super) id: u64,
    pub(super) sender: Sender<Message>,
    pub(super) pending: SlotMap<TaskKey, Pending>,
}

thread_local! {
    pub(super) static RUNTIME: RefCell<Option<Runtime>> = const { RefCell::new(None) };
}

/// Lets this thread spawn tasks, delivering results through `handle`'s
/// loop. [`App`](crate::App) does this for you; call it only for a calloop
/// loop of your own. Tasks from an earlier install are dropped: queued
/// ones never run, and results of running ones are discarded.
pub fn install<D: 'static>(handle: &LoopHandle<'static, D>) -> Result<(), calloop::Error> {
    let (sender, channel): (_, Channel<Message>) = channel::channel();
    handle
        .insert_source(channel, |event, _, _| {
            let channel::Event::Msg((key, result)) = event else { return };
            let pending = RUNTIME
                .with_borrow_mut(|runtime| runtime.as_mut().and_then(|r| r.pending.remove(key)));
            match (pending, result) {
                (Some(pending), Ok(value)) => batch(|| (pending.done)(value)),
                (Some(_), Err(())) => tracing::error!(?key, "background task panicked"),
                // Cancelled: the result is dropped here, on the loop thread.
                (None, _) => {}
            }
        })
        .map_err(|e| e.error)?;
    let stale: Vec<Pending> = RUNTIME.with_borrow_mut(|runtime| match runtime {
        // Same map, emptied: the keys of earlier tasks stay invalid, so
        // their results (still arriving on the old loop) match no new task.
        Some(runtime) => {
            runtime.sender = sender;
            runtime.pending.drain().map(|(_, pending)| pending).collect()
        }
        None => {
            let id = NEXT_RUNTIME.fetch_add(1, Ordering::Relaxed);
            *runtime = Some(Runtime { id, sender, pending: SlotMap::with_key() });
            Vec::new()
        }
    });
    // Outside the borrow: callbacks and jobs may own other tasks' handles.
    for pending in stale {
        let job = pending.pool.cancel(pending.job);
        drop((pending.done, job));
    }
    Ok(())
}
