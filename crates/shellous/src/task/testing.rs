//! Helpers for tests that run tasks: a loop to deliver results, and pools
//! of their own.

use std::sync::atomic::Ordering;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use calloop::EventLoop;

use super::{NEXT_JOB, Pool, Priority, install};

/// A loop with tasks installed on this (test) thread.
pub(crate) fn event_loop() -> EventLoop<'static, ()> {
    let event_loop = EventLoop::try_new().unwrap();
    install(&event_loop.handle()).unwrap();
    event_loop
}

/// Dispatches until `until` holds, for at most two seconds.
pub(crate) fn run_until(event_loop: &mut EventLoop<'static, ()>, mut until: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(2);
    while !until() && Instant::now() < deadline {
        event_loop.dispatch(Some(Duration::from_millis(5)), &mut ()).unwrap();
    }
}

/// Dispatches for `ms` milliseconds.
pub(crate) fn run_for(event_loop: &mut EventLoop<'static, ()>, ms: u64) {
    let end = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < end {
        event_loop.dispatch(Some(Duration::from_millis(5)), &mut ()).unwrap();
    }
}

/// A pool of its own with `threads` workers, so tests running in parallel
/// do not share a queue.
pub(crate) fn private_pool(threads: usize) -> &'static Pool {
    Box::leak(Box::new(Pool::new("shellous-test", threads)))
}

/// Queues a bare job, with no task (or loop) around it.
pub(crate) fn submit_raw(pool: &'static Pool, job: impl FnOnce() + Send + 'static) {
    pool.submit(NEXT_JOB.fetch_add(1, Ordering::Relaxed), Priority::Normal, Box::new(job));
}

/// Keeps `pool`'s only worker busy until the returned sender is dropped.
pub(crate) fn occupy(pool: &'static Pool) -> mpsc::Sender<()> {
    let (open, wait) = mpsc::channel::<()>();
    let (started, has_started) = mpsc::channel();
    submit_raw(pool, move || {
        started.send(()).unwrap();
        let _ = wait.recv();
    });
    has_started.recv_timeout(Duration::from_secs(2)).expect("the worker took the job");
    open
}

/// Priorities of the jobs waiting on `pool`, oldest first.
pub(crate) fn queued_priorities(pool: &Pool) -> Vec<Priority> {
    let state = pool.lock();
    let mut jobs: Vec<_> = state.jobs.iter().map(|(id, q)| (*id, q.priority)).collect();
    jobs.sort_unstable_by_key(|(id, _)| *id);
    jobs.into_iter().map(|(_, priority)| priority).collect()
}
