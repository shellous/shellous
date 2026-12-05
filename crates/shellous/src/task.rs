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
//! Workers are a small pool shared by the whole process: at most 4 threads
//! (fewer on smaller machines), started when work arrives and gone after a
//! few idle seconds, so an idle shell has no threads. Jobs run in the order
//! they were spawned.
//!
//! A task belongs to the reactive scope that spawned it (a view, an effect
//! run). When that scope is disposed or reruns, the task is cancelled: if it
//! has not started it never runs, and its result is never delivered.

use std::any::Any;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, LazyLock, Mutex, MutexGuard};
use std::time::Duration;

use calloop::LoopHandle;
use calloop::channel::{self, Channel, Sender};
use shellous_reactive::{ReadSignal, batch, effect, memo, on_cleanup, signal, untrack};
use slotmap::{SlotMap, new_key_type};

/// Runs `work` on a worker thread, then `done` with its result on the loop
/// thread, inside a batch (signal writes in `done` update views once).
///
/// The task is cancelled when the current reactive scope is disposed or
/// reruns, or by [`Task::cancel`]. A panic in `work` is logged and `done`
/// is not called.
///
/// # Panics
///
/// If this thread has no shellous event loop: create the [`App`](crate::App)
/// first (or call [`install`] for your own loop).
pub fn spawn_blocking<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
    done: impl FnOnce(T) + 'static,
) -> Task {
    let cancelled = Arc::new(AtomicBool::new(false));
    let (key, sender) = RUNTIME.with_borrow_mut(|runtime| {
        let runtime = runtime.as_mut().expect(
            "spawn_blocking needs a shellous event loop on this thread: create the App first",
        );
        let done: Done = Box::new(move |result| match result.downcast::<T>() {
            Ok(value) => done(*value),
            Err(_) => unreachable!("a task's result has the type it was spawned with"),
        });
        (runtime.pending.insert(done), runtime.sender.clone())
    });

    let flag = Arc::clone(&cancelled);
    pool().submit(Box::new(move || {
        if flag.load(Ordering::Relaxed) {
            return;
        }
        let result =
            catch_unwind(AssertUnwindSafe(work)).map(|v| Box::new(v) as Box<dyn Any + Send>);
        // The loop may be gone (shutting down): nothing to deliver to.
        let _ = sender.send((key, result.map_err(|_| ())));
    }));

    let task = Task { key, cancelled };
    let handle = task.clone();
    on_cleanup(move || handle.cancel());
    task
}

/// A signal holding `work(source())`, computed on a worker thread.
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
    let out = signal(None);
    let work = Arc::new(work);
    // Only a new value re-runs the effect below, which cancels the job of
    // its previous run.
    let source = memo(source);
    effect(move || {
        let value = source.get();
        let work = Arc::clone(&work);
        // This run owns the task: the next run cancels it.
        untrack(|| spawn_blocking(move || work(value), move |result| out.set(Some(result))));
    });
    out.read_only()
}

/// A spawned task. Cancelling it is optional: tasks are cancelled with the
/// reactive scope that spawned them.
#[derive(Debug, Clone)]
pub struct Task {
    key: TaskKey,
    cancelled: Arc<AtomicBool>,
}

impl Task {
    /// Makes sure the result is never delivered, and skips the work if it
    /// has not started. Work already running finishes; its result is dropped.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
        // The result callback may hold signals of a scope being disposed.
        // Dropped outside the borrow: it may own other tasks' handles.
        let done = RUNTIME
            .with_borrow_mut(|runtime| runtime.as_mut().and_then(|r| r.pending.remove(self.key)));
        drop(done);
    }

    /// False once the result was delivered or the task cancelled.
    pub fn is_pending(&self) -> bool {
        !self.cancelled.load(Ordering::Relaxed)
            && RUNTIME.with_borrow(|runtime| {
                runtime.as_ref().is_some_and(|r| r.pending.contains_key(self.key))
            })
    }
}

new_key_type! {
    /// Identifies a spawned task on its loop thread. A key is never
    /// reused for another task, even after a new [`install`].
    struct TaskKey;
}

type Done = Box<dyn FnOnce(Box<dyn Any + Send>)>;
/// A task's key and its result, or `Err` if it panicked.
type Message = (TaskKey, Result<Box<dyn Any + Send>, ()>);

/// The loop thread's side: where results arrive and what to call with them.
struct Runtime {
    sender: Sender<Message>,
    /// Result callbacks of tasks not yet delivered or cancelled.
    pending: SlotMap<TaskKey, Done>,
}

thread_local! {
    static RUNTIME: RefCell<Option<Runtime>> = const { RefCell::new(None) };
}

/// Lets this thread spawn tasks, delivering results through `handle`'s
/// loop. [`App`](crate::App) does this for you; call it only for a calloop
/// loop of your own. Tasks from an earlier install that are still running
/// are dropped.
pub fn install<D: 'static>(handle: &LoopHandle<'static, D>) -> Result<(), calloop::Error> {
    let (sender, channel): (_, Channel<Message>) = channel::channel();
    handle
        .insert_source(channel, |event, _, _| {
            let channel::Event::Msg((key, result)) = event else { return };
            let done = RUNTIME
                .with_borrow_mut(|runtime| runtime.as_mut().and_then(|r| r.pending.remove(key)));
            match (done, result) {
                (Some(done), Ok(value)) => batch(|| done(value)),
                (Some(_), Err(())) => tracing::error!(?key, "background task panicked"),
                // Cancelled: the result is dropped here, on the loop thread.
                (None, _) => {}
            }
        })
        .map_err(|e| e.error)?;
    let stale: Vec<Done> = RUNTIME.with_borrow_mut(|runtime| match runtime {
        // Same map, emptied: the keys of earlier tasks stay invalid, so
        // their results (still arriving on the old loop) match no new task.
        Some(runtime) => {
            runtime.sender = sender;
            runtime.pending.drain().map(|(_, done)| done).collect()
        }
        None => {
            *runtime = Some(Runtime { sender, pending: SlotMap::with_key() });
            Vec::new()
        }
    });
    // Dropped outside the borrow: callbacks may own other tasks' handles.
    drop(stale);
    Ok(())
}

type Job = Box<dyn FnOnce() + Send>;

/// Worker threads, shared by every loop in the process.
struct Pool {
    state: Mutex<PoolState>,
    wake: Condvar,
    max_threads: usize,
}

struct PoolState {
    queue: VecDeque<Job>,
    threads: usize,
    idle: usize,
}

/// How long a worker waits for work before exiting.
const IDLE_EXIT: Duration = Duration::from_secs(5);
/// Upper bound on workers: decoding many images at once mostly costs
/// memory (each holds a full-size decode) past this.
const MAX_THREADS: usize = 4;

fn pool() -> &'static Pool {
    static POOL: LazyLock<Pool> = LazyLock::new(|| {
        return_big_frees_to_system();
        Pool {
            state: Mutex::new(PoolState { queue: VecDeque::new(), threads: 0, idle: 0 }),
            wake: Condvar::new(),
            max_threads: std::thread::available_parallelism()
                .map_or(1, |n| n.get())
                .clamp(1, MAX_THREADS),
        }
    });
    &POOL
}

/// Makes glibc serve every allocation of 1 MB or more with its own mapping,
/// unmapped on free.
///
/// glibc gives each thread that allocates its own arena, and its default
/// threshold for mapping big allocations grows with the sizes freed (up to
/// 32 MB). After a few image decodes on workers, buffers that size come
/// from the arenas, which keep the memory after it is freed: 150 thumbnail
/// decodes left 220-270 MB behind after the workers exited. With a fixed
/// threshold the same run keeps 13-18 MB, and peaks 100 MB lower.
/// Process-wide; set once, when the first task is spawned.
fn return_big_frees_to_system() {
    #[cfg(target_env = "gnu")]
    // SAFETY: mallopt only changes glibc's allocation strategy; it is safe
    // to call at any time.
    unsafe {
        libc::mallopt(libc::M_MMAP_THRESHOLD, 1 << 20);
    }
}

impl Pool {
    fn lock(&self) -> MutexGuard<'_, PoolState> {
        // Jobs run outside the lock and catch their panics: never poisoned
        // in practice; recover anyway.
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn submit(&'static self, job: Job) {
        let mut state = self.lock();
        state.queue.push_back(job);
        if state.idle > 0 {
            self.wake.notify_one();
        }
        // A woken worker counts as idle until it runs, so compare against
        // the whole queue: a burst of jobs still gets more threads.
        if state.queue.len() > state.idle && state.threads < self.max_threads {
            let spawned = std::thread::Builder::new()
                .name("shellous-worker".into())
                .spawn(move || self.work());
            match spawned {
                Ok(_) => state.threads += 1,
                // The queued job waits for a running worker, if any.
                Err(error) => tracing::error!(%error, "cannot start a worker thread"),
            }
        }
    }

    /// A worker: runs jobs until none came for `IDLE_EXIT`.
    fn work(&self) {
        let mut state = self.lock();
        loop {
            if let Some(job) = state.queue.pop_front() {
                drop(state);
                job();
                state = self.lock();
                continue;
            }
            state.idle += 1;
            let (guard, wait) =
                self.wake.wait_timeout(state, IDLE_EXIT).unwrap_or_else(|e| e.into_inner());
            state = guard;
            state.idle -= 1;
            if wait.timed_out() && state.queue.is_empty() {
                state.threads -= 1;
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests;
