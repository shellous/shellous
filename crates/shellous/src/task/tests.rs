use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicUsize};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use shellous_reactive::{create_root, effect, signal};

use super::testing::*;
use super::*;

mod pool;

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

type Order = Arc<Mutex<Vec<&'static str>>>;

/// Queues a job on `pool` that notes `name` in `order` when it runs.
fn note(pool: &'static Pool, priority: Priority, order: &Order, name: &'static str) -> Task {
    let order = Arc::clone(order);
    spawn_on(pool, priority, move || order.lock().unwrap().push(name), |()| {})
}

/// Tickets in `pool`'s queues, stale ones included.
fn tickets(pool: &Pool) -> usize {
    pool.lock().levels.iter().map(VecDeque::len).sum()
}

#[test]
fn a_new_install_drops_the_queued_jobs_of_the_old_one() {
    let mut event_loop = event_loop();
    let pool = private_pool(1);
    let busy = occupy(pool);
    let order = Order::default();
    let old = note(pool, Priority::Normal, &order, "old");
    install(&event_loop.handle()).unwrap();
    assert!(pool.lock().jobs.is_empty(), "left the queue");
    assert!(!old.is_pending());
    drop(busy);
    run_for(&mut event_loop, 50);
    assert!(order.lock().unwrap().is_empty(), "never ran");
}

#[test]
fn a_task_from_another_loop_thread_never_touches_this_threads_tasks() {
    let _event_loop = event_loop();
    let pool = private_pool(1);
    let busy = occupy(pool);
    let order = Order::default();
    // The first task of this thread: the same key as the first task of the
    // other thread's map.
    let ours = note(pool, Priority::Normal, &order, "ours");
    let theirs_was_pending = std::thread::spawn(move || {
        let _event_loop = event_loop();
        let theirs = note(pool, Priority::Normal, &Order::default(), "theirs");
        ours.cancel();
        theirs.is_pending()
    })
    .join()
    .unwrap();
    assert!(theirs_was_pending, "cancelling our task left theirs alone");
    drop(busy);
}

#[test]
fn resource_priority_follows_its_signal_without_restarting_the_job() {
    let mut event_loop = event_loop();
    let pool = private_pool(1);
    let busy = occupy(pool);
    let order = Order::default();
    let ((urgent, a, b), _owner) = create_root(|| {
        let urgent = signal(false);
        let (oa, ob) = (Arc::clone(&order), Arc::clone(&order));
        let a = resource_on(
            pool,
            None::<fn() -> Priority>,
            || (),
            move |()| oa.lock().unwrap().push("a"),
        );
        let b = resource_on(
            pool,
            Some(move || if urgent.get() { Priority::High } else { Priority::Low }),
            || (),
            move |()| ob.lock().unwrap().push("b"),
        );
        (urgent, a, b)
    });
    urgent.set(true);
    assert_eq!(pool.lock().jobs.len(), 2, "moved, not spawned again");
    drop(busy);
    run_until(&mut event_loop, || a.get().is_some() && b.get().is_some());
    assert_eq!(*order.lock().unwrap(), ["b", "a"]);
}

#[test]
fn io_work_runs_on_the_io_pool() {
    let mut event_loop = event_loop();
    let name = Rc::new(RefCell::new(None));
    let n = Rc::clone(&name);
    spawn_io(
        || std::thread::current().name().map(str::to_owned),
        move |thread| *n.borrow_mut() = thread,
    );
    run_until(&mut event_loop, || name.borrow().is_some());
    assert_eq!(name.borrow().as_deref(), Some("shellous-io"));
}

#[test]
fn io_work_is_not_held_up_by_busy_cpu_workers() {
    let mut event_loop = event_loop();
    let cpu = private_pool(1);
    let _busy = occupy(cpu);
    let done = Rc::new(Cell::new(false));
    let d = Rc::clone(&done);
    let cpu_job = spawn_on(cpu, Priority::High, || (), |()| {});
    spawn_io(|| (), move |()| d.set(true));
    run_until(&mut event_loop, || done.get());
    assert!(done.get(), "I/O finished while the CPU pool was full");
    assert!(cpu_job.is_pending(), "CPU job still waiting");
}

#[test]
fn a_task_spawned_from_done_belongs_to_the_spawning_scope() {
    let mut event_loop = event_loop();
    let cpu = private_pool(1);
    let busy = occupy(cpu);
    let order = Order::default();
    let read = Rc::new(Cell::new(false));
    let ((), owner) = create_root(|| {
        let (order, read) = (Arc::clone(&order), Rc::clone(&read));
        spawn_io(
            || (),
            move |()| {
                read.set(true);
                // Waits behind `busy`: still queued when the scope goes.
                spawn_on(
                    cpu,
                    Priority::Normal,
                    move || order.lock().unwrap().push("decode"),
                    |()| {},
                );
            },
        );
    });
    run_until(&mut event_loop, || read.get());
    assert_eq!(cpu.lock().jobs.len(), 1, "the follow-up is queued");
    owner.dispose();
    assert!(cpu.lock().jobs.is_empty(), "cancelled with the scope");
    drop(busy);
    run_for(&mut event_loop, 50);
    assert!(order.lock().unwrap().is_empty(), "never ran");
}
