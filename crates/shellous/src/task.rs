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

use std::any::Any;
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, LazyLock, Mutex, MutexGuard, Once};
use std::time::Duration;

use calloop::LoopHandle;
use calloop::channel::{self, Channel, Sender};
use shellous_reactive::{Owner, ReadSignal, batch, effect, memo, on_cleanup, signal, untrack};
use slotmap::{SlotMap, new_key_type};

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

new_key_type! {
    /// Identifies a spawned task on its loop thread. A key is never
    /// reused for another task, even after a new [`install`].
    struct TaskKey;
}

/// Gives each job an id no other job in the process has, ever.
static NEXT_JOB: AtomicU64 = AtomicU64::new(0);
/// Gives each thread's [`Runtime`] an id.
static NEXT_RUNTIME: AtomicU64 = AtomicU64::new(0);

type Done = Box<dyn FnOnce(Box<dyn Any + Send>)>;
/// A task's key and its result, or `Err` if it panicked.
type Message = (TaskKey, Result<Box<dyn Any + Send>, ()>);

/// A task not yet delivered or cancelled.
struct Pending {
    done: Done,
    /// Its job, to drop from `pool` if a new [`install`] orphans it.
    job: u64,
    pool: &'static Pool,
}

/// The loop thread's side: where results arrive and what to call with them.
struct Runtime {
    id: u64,
    sender: Sender<Message>,
    pending: SlotMap<TaskKey, Pending>,
}

thread_local! {
    static RUNTIME: RefCell<Option<Runtime>> = const { RefCell::new(None) };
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

type Job = Box<dyn FnOnce() + Send>;

/// Worker threads, shared by every loop in the process.
pub(crate) struct Pool {
    /// Worker thread names.
    name: &'static str,
    state: Mutex<PoolState>,
    wake: Condvar,
    max_threads: usize,
}

/// A pool's queue: every operation on it is O(1) (amortized).
///
/// Each priority has a FIFO of tickets naming jobs. Moving a job to another
/// priority gives it a new ticket there and leaves the old one behind,
/// stale; so does cancelling it. Stale tickets are skipped when reached,
/// and swept out once they outnumber the live jobs (see
/// [`PoolState::sweep_if_stale`]), so they never pile up.
struct PoolState {
    /// Jobs not started or cancelled yet, by id.
    jobs: HashMap<u64, Queued>,
    /// Tickets per priority, indexed by `Priority as usize`.
    levels: [VecDeque<Ticket>; 3],
    threads: usize,
    idle: usize,
}

struct Queued {
    job: Job,
    priority: Priority,
    /// Its current ticket: tickets with another number are stale.
    ticket: u32,
}

/// A place in a priority's queue for job `job`, valid while it is the
/// job's current ticket.
#[derive(Clone, Copy)]
struct Ticket {
    job: u64,
    number: u32,
}

/// How long a worker waits for work before exiting.
const IDLE_EXIT: Duration = Duration::from_secs(5);
/// Upper bound on CPU workers: decoding many images at once mostly costs
/// memory (each holds a full-size decode) past this.
const MAX_CPU_THREADS: usize = 4;
/// Upper bound on I/O workers: they mostly wait, so more of them is cheap,
/// and a few stuck on a dead mount leave room for the rest.
const MAX_IO_THREADS: usize = 8;
/// Queue capacity kept when a pool runs dry; past this, a burst's memory
/// is given back.
const KEEP_CAPACITY: usize = 64;

pub(crate) static CPU: LazyLock<Pool> = LazyLock::new(|| {
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
    Pool::new("shellous-worker", cores.clamp(1, MAX_CPU_THREADS))
});
pub(crate) static IO: LazyLock<Pool> = LazyLock::new(|| Pool::new("shellous-io", MAX_IO_THREADS));

/// Whether [`return_big_frees_to_system`] may run (see [`tune_allocator`]).
static TUNE_ALLOCATOR: AtomicBool = AtomicBool::new(true);
/// Run by the first task spawned in the process.
static ALLOCATOR_TUNED: Once = Once::new();

/// Whether shellous may tune glibc's allocator for image work when the
/// first task is spawned (on by default; nothing to tune with other C
/// libraries).
///
/// glibc gives each thread that allocates its own arena, and its default
/// threshold for mapping big allocations grows with the sizes freed (up to
/// 32 MB). After a few image decodes on workers, buffers that size come
/// from the arenas, which keep the memory after it is freed: 150 thumbnail
/// decodes left 220-270 MB behind after the workers exited. Shellous
/// therefore sets a fixed 1 MB `M_MMAP_THRESHOLD`, so every allocation that
/// big gets its own mapping, unmapped on free: the same run keeps 13-18 MB,
/// and peaks 100 MB lower.
///
/// That setting is process-wide. Turn it off if your program tunes malloc
/// itself or has allocation patterns it hurts (many short-lived buffers just
/// over 1 MB pay for a mapping each). It is also skipped when the
/// environment sets the threshold (`MALLOC_MMAP_THRESHOLD_`, or
/// `glibc.malloc.mmap_threshold` in `GLIBC_TUNABLES`), and pointless with a
/// `#[global_allocator]` of your own.
///
/// Call it before the first task is spawned; later calls change nothing
/// (and log a warning).
pub fn tune_allocator(on: bool) {
    TUNE_ALLOCATOR.store(on, Ordering::Relaxed);
    if ALLOCATOR_TUNED.is_completed() {
        tracing::warn!(on, "tune_allocator called after the first task was spawned: no effect");
    }
}

/// Sets glibc's mmap threshold as [`tune_allocator`] describes, unless
/// turned off. Process-wide; run once, when the first task is spawned.
fn return_big_frees_to_system() {
    #[cfg(target_env = "gnu")]
    {
        if !TUNE_ALLOCATOR.load(Ordering::Relaxed) {
            tracing::debug!("allocator left as is: turned off");
            return;
        }
        let tunables = std::env::var_os("GLIBC_TUNABLES").unwrap_or_default();
        if std::env::var_os("MALLOC_MMAP_THRESHOLD_").is_some()
            || tunables.to_string_lossy().contains("glibc.malloc.mmap_threshold")
        {
            tracing::debug!("allocator left as is: the environment sets the mmap threshold");
            return;
        }
        // SAFETY: mallopt only changes glibc's allocation strategy; it is
        // safe to call at any time.
        unsafe {
            libc::mallopt(libc::M_MMAP_THRESHOLD, 1 << 20);
        }
    }
}

impl Pool {
    fn new(name: &'static str, max_threads: usize) -> Self {
        Pool {
            name,
            state: Mutex::new(PoolState {
                jobs: HashMap::new(),
                levels: Default::default(),
                threads: 0,
                idle: 0,
            }),
            wake: Condvar::new(),
            max_threads,
        }
    }

    fn lock(&self) -> MutexGuard<'_, PoolState> {
        // Jobs run outside the lock and workers catch their panics: never
        // poisoned in practice; recover anyway.
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Queues `job` under `id` (fresh from [`NEXT_JOB`]).
    fn submit(&'static self, id: u64, priority: Priority, job: Job) {
        ALLOCATOR_TUNED.call_once(return_big_frees_to_system);

        let mut state = self.lock();
        state.jobs.insert(id, Queued { job, priority, ticket: 0 });
        state.levels[priority as usize].push_back(Ticket { job: id, number: 0 });
        if state.idle > 0 {
            self.wake.notify_one();
        }
        // A woken worker counts as idle until it runs, so compare against
        // all queued jobs: a burst still gets more threads.
        if state.jobs.len() > state.idle && state.threads < self.max_threads {
            let spawned =
                std::thread::Builder::new().name(self.name.into()).spawn(move || self.work());
            match spawned {
                Ok(_) => state.threads += 1,
                // The queued job waits for a running worker, or the next
                // submit tries again.
                Err(error) => tracing::error!(%error, "cannot start a worker thread"),
            }
        }
    }

    /// Takes job `id` out of the queue if it has not started, for the
    /// caller to drop (outside the lock).
    fn cancel(&self, id: u64) -> Option<Job> {
        let mut state = self.lock();
        let queued = state.jobs.remove(&id)?;
        state.sweep_if_stale();
        Some(queued.job)
    }

    /// Requeues job `id` at `priority`, behind the jobs already there, if
    /// it is still waiting with another priority.
    fn set_priority(&self, id: u64, priority: Priority) {
        let mut state = self.lock();
        let Some(queued) = state.jobs.get_mut(&id).filter(|q| q.priority != priority) else {
            return;
        };
        queued.priority = priority;
        queued.ticket = queued.ticket.wrapping_add(1);
        let ticket = Ticket { job: id, number: queued.ticket };
        state.levels[priority as usize].push_back(ticket);
        state.sweep_if_stale();
    }

    /// A worker: runs jobs until none came for `IDLE_EXIT`.
    fn work(&self) {
        let mut state = self.lock();
        loop {
            if let Some(job) = state.take_next() {
                drop(state);
                // Panics in `work` are caught inside the job; this catches
                // the rest (a result or capture whose drop panics), which
                // would otherwise end the thread without counting it out.
                if catch_unwind(AssertUnwindSafe(job)).is_err() {
                    tracing::error!("a background job panicked outside its work");
                }
                state = self.lock();
                continue;
            }
            state.idle += 1;
            let (guard, wait) =
                self.wake.wait_timeout(state, IDLE_EXIT).unwrap_or_else(|e| e.into_inner());
            state = guard;
            state.idle -= 1;
            if wait.timed_out() && state.jobs.is_empty() {
                state.threads -= 1;
                return;
            }
        }
    }
}

impl PoolState {
    /// Removes and returns the job to run next: the highest priority, the
    /// first to get it among equals. Stale tickets met on the way go.
    fn take_next(&mut self) -> Option<Job> {
        for level in self.levels.iter_mut().rev() {
            while let Some(ticket) = level.pop_front() {
                if is_current(&self.jobs, ticket) {
                    return self.jobs.remove(&ticket.job).map(|q| q.job);
                }
            }
        }
        // Every live job has a current ticket, so none is left.
        debug_assert!(self.jobs.is_empty());
        self.trim();
        None
    }

    /// Drops stale tickets once they are more than the live jobs (and a
    /// few): O(tickets), at most once per as many new stale ones.
    fn sweep_if_stale(&mut self) {
        if self.jobs.is_empty() {
            self.trim();
            return;
        }
        let tickets: usize = self.levels.iter().map(VecDeque::len).sum();
        if tickets > 2 * self.jobs.len() + 32 {
            let jobs = &self.jobs;
            for level in &mut self.levels {
                level.retain(|&ticket| is_current(jobs, ticket));
            }
        }
    }

    /// With no job left: forgets stale tickets, and gives back what a
    /// burst grew the queue to.
    fn trim(&mut self) {
        for level in &mut self.levels {
            level.clear();
            level.shrink_to(KEEP_CAPACITY);
        }
        self.jobs.shrink_to(KEEP_CAPACITY);
    }
}

/// Whether `ticket` still places its job.
fn is_current(jobs: &HashMap<u64, Queued>, ticket: Ticket) -> bool {
    jobs.get(&ticket.job).is_some_and(|q| q.ticket == ticket.number)
}

#[cfg(test)]
pub(crate) mod testing;
#[cfg(test)]
mod tests;
