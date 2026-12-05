use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use calloop::EventLoop;
use shellous_reactive::{create_root, effect, signal};

use super::*;

/// A loop with tasks installed on this (test) thread.
fn event_loop() -> EventLoop<'static, ()> {
    let event_loop = EventLoop::try_new().unwrap();
    install(&event_loop.handle()).unwrap();
    event_loop
}

/// Dispatches until `until` holds, for at most two seconds.
fn run_until(event_loop: &mut EventLoop<'static, ()>, until: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(2);
    while !until() && Instant::now() < deadline {
        event_loop.dispatch(Some(Duration::from_millis(5)), &mut ()).unwrap();
    }
}

/// Dispatches for `ms` milliseconds.
fn run_for(event_loop: &mut EventLoop<'static, ()>, ms: u64) {
    let end = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < end {
        event_loop.dispatch(Some(Duration::from_millis(5)), &mut ()).unwrap();
    }
}

#[test]
fn work_runs_on_a_worker_and_the_result_comes_back_to_the_loop_thread() {
    let mut event_loop = event_loop();
    let result = Rc::new(Cell::new(None));
    let r = Rc::clone(&result);
    let task = spawn_blocking(|| std::thread::current().id(), move |id| r.set(Some(id)));
    assert!(task.is_pending());
    run_until(&mut event_loop, || result.get().is_some());
    let worker = result.get().expect("delivered");
    assert_ne!(worker, std::thread::current().id(), "not run on the loop thread");
    assert!(!task.is_pending());
}

#[test]
fn disposing_the_scope_cancels_delivery() {
    let mut event_loop = event_loop();
    let delivered = Rc::new(Cell::new(false));
    let d = Rc::clone(&delivered);
    let ((), owner) = create_root(|| {
        spawn_blocking(|| std::thread::sleep(Duration::from_millis(30)), move |()| d.set(true));
    });
    owner.dispose();
    run_for(&mut event_loop, 100);
    assert!(!delivered.get());
}

#[test]
fn cancel_stops_delivery_at_once() {
    let mut event_loop = event_loop();
    let delivered = Rc::new(Cell::new(false));
    let d = Rc::clone(&delivered);
    let task = spawn_blocking(|| (), move |()| d.set(true));
    task.cancel();
    assert!(!task.is_pending());
    run_for(&mut event_loop, 50);
    assert!(!delivered.get());
}

#[test]
fn panicking_work_is_logged_and_the_loop_survives() {
    let mut event_loop = event_loop();
    let after = Rc::new(Cell::new(false));
    let failed = spawn_blocking(|| panic!("boom"), |()| unreachable!("no result for a panic"));
    let a = Rc::clone(&after);
    spawn_blocking(|| 1, move |_| a.set(true));
    run_until(&mut event_loop, || after.get() && !failed.is_pending());
    assert!(after.get(), "other tasks still deliver");
    assert!(!failed.is_pending());
}

#[test]
fn resource_follows_its_source_and_drops_stale_results() {
    let mut event_loop = event_loop();
    let source = signal(1u64);
    // The first value is slow: its result would arrive after the second's.
    let out = resource(
        move || source.get(),
        |v| {
            if v == 1 {
                std::thread::sleep(Duration::from_millis(80));
            }
            v * 10
        },
    );
    let seen = Rc::new(RefCell::new(Vec::new()));
    let s = Rc::clone(&seen);
    effect(move || s.borrow_mut().push(out.get()));

    source.set(2);
    run_until(&mut event_loop, || out.get() == Some(20));
    run_for(&mut event_loop, 150);
    assert_eq!(*seen.borrow(), [None, Some(20)], "the slow, stale result never shows");

    // Keeps the last value while the next one is computed.
    source.set(3);
    assert_eq!(out.get(), Some(20));
    run_until(&mut event_loop, || out.get() == Some(30));
    assert_eq!(out.get(), Some(30));
}

#[test]
fn resource_keeps_its_job_when_the_source_value_does_not_change() {
    let mut event_loop = event_loop();
    let ((jobs, path, unrelated, out), _owner) = create_root(|| {
        let jobs = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (path, unrelated) = (signal("a"), signal(0));
        let counter = Arc::clone(&jobs);
        // Reads `unrelated` but returns only `path`.
        let out = resource(
            move || {
                unrelated.get();
                path.get()
            },
            move |p| {
                counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                std::thread::sleep(Duration::from_millis(20));
                p
            },
        );
        (jobs, path, unrelated, out)
    });
    for i in 1..=5 {
        unrelated.set(i);
    }
    run_until(&mut event_loop, || out.get().is_some());
    assert_eq!(out.get(), Some("a"));
    assert_eq!(jobs.load(std::sync::atomic::Ordering::SeqCst), 1, "same value: never restarted");

    path.set("b");
    run_until(&mut event_loop, || out.get() == Some("b"));
    assert_eq!(jobs.load(std::sync::atomic::Ordering::SeqCst), 2);
}

#[test]
fn a_burst_of_jobs_runs_in_parallel_even_with_a_worker_idle() {
    use std::sync::mpsc;
    if pool().max_threads < 2 {
        return;
    }
    // Leave a worker idle, waiting for work.
    let (done, finished) = mpsc::channel();
    pool().submit(Box::new(move || done.send(()).unwrap()));
    finished.recv_timeout(Duration::from_secs(2)).expect("first job ran");
    std::thread::sleep(Duration::from_millis(50));

    // Two jobs that only finish if they run at the same time.
    let (a_tx, a_rx) = mpsc::channel();
    let (b_tx, b_rx) = mpsc::channel();
    let (result_tx, result) = mpsc::channel();
    let result_b = result_tx.clone();
    pool().submit(Box::new(move || {
        a_tx.send(()).unwrap();
        result_tx.send(b_rx.recv_timeout(Duration::from_secs(2)).is_ok()).unwrap();
    }));
    pool().submit(Box::new(move || {
        b_tx.send(()).unwrap();
        result_b.send(a_rx.recv_timeout(Duration::from_secs(2)).is_ok()).unwrap();
    }));
    for _ in 0..2 {
        assert!(
            result.recv_timeout(Duration::from_secs(5)).unwrap(),
            "the two jobs ran one after the other"
        );
    }
}
