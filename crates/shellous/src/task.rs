//! Work off the event loop: decoding images, reading big files, anything
//! CPU-bound or blocking that would freeze every surface while it runs.
//!
//! [`spawn_blocking`] runs a closure on a worker thread and hands its result
//! back to the loop thread, where it can touch signals. [`resource`] wraps
//! that in a signal that follows a reactive source:
//!
//! ```no_run
//! use shellous::{Fit, Image, Size, image, signal, task::resource};
//!
//! let path = signal(String::from("wall.jpg"));
//! // Decodes again whenever `path` changes; shows the last image meanwhile.
//! let picture = resource(move || path.get(), |path| Image::open_scaled(path, Size::new(320, 180), Fit::Cover).ok());
//! let view = image(move || picture.get().flatten()).size(320, 180);
//! ```
//!
//! To show an image file, [`image_file`](crate::image_file) does this (and
//! more: decoding at the shown size, only while visible) in one call.
//!
//! There are two small pools of worker threads, shared by the whole
//! process, started when work arrives and gone after a few idle seconds,
//! so an idle shell has no threads:
//!
//! - [`spawn_blocking`] and [`resource`] use the CPU pool: at most 4
//!   threads (fewer on smaller machines). Use it for decoding, hashing,
//!   anything that keeps a core busy.
//! - [`spawn_io`] uses the I/O pool, of up to 8 threads that mostly sleep
//!   in system calls. Use it for work that can block: reading files (a
//!   network mount can take seconds), sockets, other processes. Slow I/O
//!   there never holds up the CPU pool.
//!
//! Queued jobs run by [`Priority`], highest first; within a priority, in
//! the order they were given it. [`Task::set_priority`] moves a waiting
//! job, for instance when a thumbnail scrolls on screen.
//!
//! A task belongs to the reactive scope that spawned it (a view, an effect
//! run). When that scope is disposed or reruns, the task is cancelled: if it
//! has not started it never runs, and its result is never delivered. Its
//! result callback runs in that scope too, so what the callback creates (a
//! follow-up task, say) is cleaned up with it.

mod allocator; // tuning glibc's malloc for image work
mod pool; // the worker thread pools and their priority queues
mod runtime; // the loop thread's side: delivering results

#[cfg(test)]
pub(crate) mod testing;
#[cfg(test)]
mod tests;

use std::any::Any;
use std::cell::RefCell;
use std::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use shellous_reactive::{Owner, ReadSignal, effect, memo, on_cleanup, signal, untrack};

pub use allocator::tune_allocator;
pub(crate) use pool::{CPU, IO, Pool};
pub use runtime::install;
use runtime::{Done, NEXT_JOB, Pending, RUNTIME, Runtime, TaskKey};

/// Runs `work` on a worker thread of the CPU pool, then `done` with its
/// result on the loop thread, inside a batch (signal writes in `done`
/// update views once) and in the scope that spawned the task (so a task
/// `done` spawns in turn is cancelled with that scope).
///
/// The task is cancelled when the current reactive scope is disposed or
/// reruns, or by [`Task::cancel`]. A panic in `work` is logged and `done`
/// is not called.
///
/// For work that can block on I/O, use [`spawn_io`].
///
/// # Panics
///
/// If this thread has no shellous event loop: create the [`App`](crate::App)
/// first (or call [`install`] for your own loop).
pub fn spawn_blocking<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
    done: impl FnOnce(T) + 'static,
) -> Task {
    spawn_on(&CPU, Priority::Normal, work, done)
}

/// Like [`spawn_blocking`], but on the I/O pool: for work that spends its
/// time waiting (reading files, sockets, child processes) rather than
/// computing. A stalled read here never delays CPU work, and the reverse.
///
/// Keep the CPU part out of it: read the bytes here, and decode them with
/// [`spawn_blocking`] from `done`.
///
/// # Panics
///
/// Like [`spawn_blocking`].
pub fn spawn_io<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
    done: impl FnOnce(T) + 'static,
) -> Task {
    spawn_on(&IO, Priority::Normal, work, done)
}

pub(crate) fn spawn_on<T: Send + 'static>(
    pool: &'static Pool,
    priority: Priority,
    work: impl FnOnce() -> T + Send + 'static,
    done: impl FnOnce(T) + 'static,
) -> Task {
    let job = NEXT_JOB.fetch_add(1, Ordering::Relaxed);
    let (key, runtime, sender) = RUNTIME.with_borrow_mut(|runtime| {
        let runtime = runtime.as_mut().expect(
            "spawning a task needs a shellous event loop on this thread: create the App first",
        );
        let owner = Owner::current();
        let done: Done = Box::new(move |result| match result.downcast::<T>() {
            Ok(value) => match owner {
                Some(owner) => owner.run_in(|| done(*value)),
                None => done(*value),
            },
            Err(_) => unreachable!("a task's result has the type it was spawned with"),
        });
        let key = runtime.pending.insert(Pending { done, job, pool });
        (key, runtime.id, runtime.sender.clone())
    });

    pool.submit(
        job,
        priority,
        Box::new(move || {
            let result =
                catch_unwind(AssertUnwindSafe(work)).map(|v| Box::new(v) as Box<dyn Any + Send>);
            // The loop may be gone (shutting down): nothing to deliver to.
            let _ = sender.send((key, result.map_err(|_| ())));
        }),
    );

    let task = Task { key, runtime, job, pool };
    let handle = task.clone();
    on_cleanup(move || handle.cancel());
    task
}

/// A signal holding `work(source())`, computed on a worker thread of the
/// CPU pool.
///
/// `None` until the first result arrives. When the value `source` returns
/// changes, `work` runs again with the new value; the signal keeps the last
/// result until the new one is ready, and results made stale by a newer
/// source value are dropped (unstarted ones never run). A change to what
/// `source` reads that leaves its value equal does nothing: the job keeps
/// running.
///
/// The signal and its tasks belong to the current reactive scope.
pub fn resource<S, T>(
    source: impl Fn() -> S + 'static,
    work: impl Fn(S) -> T + Send + Sync + 'static,
) -> ReadSignal<Option<T>>
where
    S: PartialEq + Clone + Send + 'static,
    T: Send + 'static,
{
    resource_on(&CPU, None::<fn() -> Priority>, source, work)
}

/// Like [`resource`], with its jobs queued at `priority()`. A change of
/// priority moves the waiting job in the queue without starting it over:
///
/// ```no_run
/// # use shellous::{Fit, Image, Size, Visible, signal, task::{Priority, resource_with}};
/// # let path = "thumb.jpg";
/// let seen = signal(None::<Visible>);
/// let thumb = resource_with(
///     // What is on screen decodes before what is only near it.
///     move || match seen.get() {
///         Some(v) if v.on_screen => Priority::Normal,
///         _ => Priority::Low,
///     },
///     move || seen.get().filter(|v| v.near).map(|v| v.size),
///     move |size| Image::open_scaled(path, size?, Fit::Cover).ok(),
/// );
/// ```
pub fn resource_with<S, T>(
    priority: impl Fn() -> Priority + 'static,
    source: impl Fn() -> S + 'static,
    work: impl Fn(S) -> T + Send + Sync + 'static,
) -> ReadSignal<Option<T>>
where
    S: PartialEq + Clone + Send + 'static,
    T: Send + 'static,
{
    resource_on(&CPU, Some(priority), source, work)
}

/// [`resource`] on `pool`. Without `priority`, jobs are queued at
/// [`Priority::Normal`] and nothing watches for changes.
fn resource_on<S, T>(
    pool: &'static Pool,
    priority: Option<impl Fn() -> Priority + 'static>,
    source: impl Fn() -> S + 'static,
    work: impl Fn(S) -> T + Send + Sync + 'static,
) -> ReadSignal<Option<T>>
where
    S: PartialEq + Clone + Send + 'static,
    T: Send + 'static,
{
    let out = signal(None);
    let work = Arc::new(work);
    let priority = priority.map(memo);
    // The job of the latest run, to reprioritize; only kept if it can be.
    let current = priority.map(|_| Rc::new(RefCell::new(None::<Task>)));
    // Only a new value re-runs the effect below, which cancels the job of
    // its previous run.
    let source = memo(source);
    let latest = current.clone();
    effect(move || {
        let value = source.get();
        let work = Arc::clone(&work);
        // This run owns the task: the next run cancels it.
        let task = untrack(|| {
            let priority = priority.map_or(Priority::Normal, |p| p.get());
            spawn_on(pool, priority, move || work(value), move |result| out.set(Some(result)))
        });
        if let Some(latest) = &latest {
            *latest.borrow_mut() = Some(task);
        }
    });
    if let (Some(priority), Some(current)) = (priority, current) {
        effect(move || {
            let priority = priority.get();
            if let Some(task) = current.borrow().as_ref() {
                task.set_priority(priority);
            }
        });
    }
    out.read_only()
}

/// Which queued jobs run first. Jobs already running are not interrupted.
///
/// Strict: a job waits while any job of a higher priority is queued on its
/// pool, so a steady stream of higher work can hold lower work back
/// indefinitely. Keep [`Low`](Self::Low) for work that is fine to wait.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Priority {
    /// Can wait: work for things that are not shown yet, such as
    /// thumbnails near the visible area.
    Low = 0,
    /// What [`spawn_blocking`], [`spawn_io`] and [`resource`] use.
    #[default]
    Normal = 1,
    /// Something the user just asked for, such as a new wallpaper.
    High = 2,
}

/// A spawned task. Cancelling it is optional: tasks are cancelled with the
/// reactive scope that spawned them. Use it on the loop thread that
/// spawned it.
#[derive(Clone)]
pub struct Task {
    key: TaskKey,
    /// The [`Runtime`] that holds `key`.
    runtime: u64,
    job: u64,
    pool: &'static Pool,
}

impl fmt::Debug for Task {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Task").field("job", &self.job).field("pool", &self.pool.name).finish()
    }
}

impl Task {
    /// Makes sure the result is never delivered, and skips the work if it
    /// has not started: the work closure is dropped right here, with what it
    /// captured. Work already running finishes; its result is dropped.
    pub fn cancel(&self) {
        // The result callback may hold signals of a scope being disposed.
        let pending = self.with_runtime(|r| r.pending.remove(self.key)).flatten();
        let job = self.pool.cancel(self.job);
        // Dropped outside the borrow and the lock: either may own other
        // tasks' handles, or spawn.
        drop(pending);
        drop(job);
    }

    /// False once the result was delivered or the task cancelled.
    pub fn is_pending(&self) -> bool {
        self.with_runtime(|r| r.pending.contains_key(self.key)).unwrap_or(false)
    }

    /// Moves the job ahead of (or behind) other queued jobs on its pool, to
    /// the back of those with the new priority. No effect once it started.
    pub fn set_priority(&self, priority: Priority) {
        self.pool.set_priority(self.job, priority);
    }

    /// Runs `f` with this thread's runtime, if it is the one that spawned
    /// the task (keys of another runtime could name a different task).
    fn with_runtime<R>(&self, f: impl FnOnce(&mut Runtime) -> R) -> Option<R> {
        RUNTIME.with_borrow_mut(|runtime| runtime.as_mut().filter(|r| r.id == self.runtime).map(f))
    }
}
