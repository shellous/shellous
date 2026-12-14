//! Worker threads, shared by every loop in the process, and their queues.

use std::collections::{HashMap, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Condvar, LazyLock, Mutex, MutexGuard};
use std::time::Duration;

use super::Priority;
use super::allocator::{ALLOCATOR_TUNED, return_big_frees_to_system};

pub(super) type Job = Box<dyn FnOnce() + Send>;

/// Worker threads, shared by every loop in the process.
pub(crate) struct Pool {
    /// Worker thread names.
    pub(super) name: &'static str,
    pub(super) state: Mutex<PoolState>,
    pub(super) wake: Condvar,
    pub(super) max_threads: usize,
}

/// A pool's queue: every operation on it is O(1) (amortized).
///
/// Each priority has a FIFO of tickets naming jobs. Moving a job to another
/// priority gives it a new ticket there and leaves the old one behind,
/// stale; so does cancelling it. Stale tickets are skipped when reached,
/// and swept out once they outnumber the live jobs (see
/// [`PoolState::sweep_if_stale`]), so they never pile up.
pub(super) struct PoolState {
    /// Jobs not started or cancelled yet, by id.
    pub(super) jobs: HashMap<u64, Queued>,
    /// Tickets per priority, indexed by `Priority as usize`.
    pub(super) levels: [VecDeque<Ticket>; 3],
    pub(super) threads: usize,
    pub(super) idle: usize,
}

pub(super) struct Queued {
    pub(super) job: Job,
    pub(super) priority: Priority,
    /// Its current ticket: tickets with another number are stale.
    pub(super) ticket: u32,
}

/// A place in a priority's queue for job `job`, valid while it is the
/// job's current ticket.
#[derive(Clone, Copy)]
pub(super) struct Ticket {
    pub(super) job: u64,
    pub(super) number: u32,
}

/// How long a worker waits for work before exiting.
pub(super) const IDLE_EXIT: Duration = Duration::from_secs(5);
/// Upper bound on CPU workers: decoding many images at once mostly costs
/// memory (each holds a full-size decode) past this.
pub(super) const MAX_CPU_THREADS: usize = 4;
/// Upper bound on I/O workers: they mostly wait, so more of them is cheap,
/// and a few stuck on a dead mount leave room for the rest.
pub(super) const MAX_IO_THREADS: usize = 8;
/// Queue capacity kept when a pool runs dry; past this, a burst's memory
/// is given back.
pub(super) const KEEP_CAPACITY: usize = 64;

pub(crate) static CPU: LazyLock<Pool> = LazyLock::new(|| {
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
    Pool::new("shellous-worker", cores.clamp(1, MAX_CPU_THREADS))
});
pub(crate) static IO: LazyLock<Pool> = LazyLock::new(|| Pool::new("shellous-io", MAX_IO_THREADS));

impl Pool {
    pub(super) fn new(name: &'static str, max_threads: usize) -> Self {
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

    pub(super) fn lock(&self) -> MutexGuard<'_, PoolState> {
        // Jobs run outside the lock and workers catch their panics: never
        // poisoned in practice; recover anyway.
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Queues `job` under `id` (fresh from [`NEXT_JOB`](super::runtime::NEXT_JOB)).
    pub(super) fn submit(&'static self, id: u64, priority: Priority, job: Job) {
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
    pub(super) fn cancel(&self, id: u64) -> Option<Job> {
        let mut state = self.lock();
        let queued = state.jobs.remove(&id)?;
        state.sweep_if_stale();
        Some(queued.job)
    }

    /// Requeues job `id` at `priority`, behind the jobs already there, if
    /// it is still waiting with another priority.
    pub(super) fn set_priority(&self, id: u64, priority: Priority) {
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
