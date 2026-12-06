use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::AtomicUsize;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use shellous_reactive::{create_root, effect, signal};

use super::testing::*;
use super::*;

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
fn a_burst_of_jobs_runs_in_parallel_even_with_a_worker_idle() {
    let pool = private_pool(2);
    // Leave a worker idle, waiting for work.
    let (done, finished) = mpsc::channel();
    submit_raw(pool, move || done.send(()).unwrap());
    finished.recv_timeout(Duration::from_secs(2)).expect("first job ran");
    std::thread::sleep(Duration::from_millis(50));

    // Two jobs that only finish if they run at the same time.
    let (a_tx, a_rx) = mpsc::channel();
    let (b_tx, b_rx) = mpsc::channel();
    let (result_tx, result) = mpsc::channel();
    let result_b = result_tx.clone();
    submit_raw(pool, move || {
        a_tx.send(()).unwrap();
        result_tx.send(b_rx.recv_timeout(Duration::from_secs(2)).is_ok()).unwrap();
    });
    submit_raw(pool, move || {
        b_tx.send(()).unwrap();
        result_b.send(a_rx.recv_timeout(Duration::from_secs(2)).is_ok()).unwrap();
    });
    for _ in 0..2 {
        assert!(
            result.recv_timeout(Duration::from_secs(5)).unwrap(),
            "the two jobs ran one after the other"
        );
    }
}

#[test]
fn queued_jobs_run_highest_priority_first_then_oldest_first() {
    let mut event_loop = event_loop();
    let pool = private_pool(1);
    let busy = occupy(pool);
    let order = Order::default();
    note(pool, Priority::Low, &order, "low");
    note(pool, Priority::Normal, &order, "normal 1");
    note(pool, Priority::High, &order, "high");
    note(pool, Priority::Normal, &order, "normal 2");
    drop(busy);
    run_until(&mut event_loop, || order.lock().unwrap().len() == 4);
    assert_eq!(*order.lock().unwrap(), ["high", "normal 1", "normal 2", "low"]);
}

#[test]
fn set_priority_moves_a_waiting_job_to_the_back_of_its_new_priority() {
    let mut event_loop = event_loop();
    let pool = private_pool(1);
    let busy = occupy(pool);
    let order = Order::default();
    note(pool, Priority::High, &order, "high");
    note(pool, Priority::Normal, &order, "first");
    let moved = note(pool, Priority::Normal, &order, "moved");
    moved.set_priority(Priority::High);
    drop(busy);
    run_until(&mut event_loop, || order.lock().unwrap().len() == 3);
    assert_eq!(*order.lock().unwrap(), ["high", "moved", "first"]);
}

#[test]
fn a_job_moved_back_and_forth_runs_once_and_leaves_no_tickets() {
    let mut event_loop = event_loop();
    let pool = private_pool(1);
    let busy = occupy(pool);
    let order = Order::default();
    note(pool, Priority::Normal, &order, "normal");
    let toggled = note(pool, Priority::Low, &order, "toggled");
    toggled.set_priority(Priority::High);
    toggled.set_priority(Priority::Low);
    toggled.set_priority(Priority::High);
    toggled.set_priority(Priority::High); // Unchanged: no new ticket.
    assert_eq!(tickets(pool), 5, "two jobs, three moves");
    drop(busy);
    run_until(&mut event_loop, || {
        let state = pool.lock();
        state.jobs.is_empty() && state.levels.iter().all(VecDeque::is_empty)
    });
    run_for(&mut event_loop, 20);
    assert_eq!(*order.lock().unwrap(), ["toggled", "normal"], "each ran once");
    assert_eq!(tickets(pool), 0, "stale tickets went with the last job");
}

#[test]
fn stale_tickets_stay_bounded_however_often_a_job_moves() {
    let _event_loop = event_loop();
    let pool = private_pool(1);
    let _busy = occupy(pool);
    let order = Order::default();
    let tasks: Vec<_> = (0..3).map(|_| note(pool, Priority::Low, &order, "job")).collect();
    for i in 0..1000 {
        tasks[i % 3].set_priority(if i % 2 == 0 { Priority::Normal } else { Priority::Low });
        let live = pool.lock().jobs.len();
        assert!(tickets(pool) <= 2 * live + 32, "{} tickets for {live} jobs", tickets(pool));
    }
}

#[test]
fn cancelling_a_queued_job_drops_its_closure_at_once_and_it_never_runs() {
    struct SetOnDrop(Arc<AtomicBool>);
    impl Drop for SetOnDrop {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    let mut event_loop = event_loop();
    let pool = private_pool(1);
    let busy = occupy(pool);
    let (dropped, ran) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
    let guard = SetOnDrop(Arc::clone(&dropped));
    let r = Arc::clone(&ran);
    let task = spawn_on(
        pool,
        Priority::Normal,
        move || {
            let _guard = guard;
            r.store(true, Ordering::SeqCst);
        },
        |()| {},
    );
    task.cancel();
    assert!(dropped.load(Ordering::SeqCst), "freed by cancel, not when a worker got to it");
    assert!(pool.lock().jobs.is_empty());
    assert!(!task.is_pending());
    drop(busy);
    run_for(&mut event_loop, 50);
    assert!(!ran.load(Ordering::SeqCst));
}

#[test]
fn thousands_of_jobs_most_cancelled_drain_quickly() {
    let mut event_loop = event_loop();
    let pool = private_pool(1);
    let busy = occupy(pool);
    let ran = Arc::new(AtomicUsize::new(0));
    let start = Instant::now();
    let tasks: Vec<Task> = (0..10_000)
        .map(|_| {
            let ran = Arc::clone(&ran);
            spawn_on(pool, Priority::Normal, move || ran.fetch_add(1, Ordering::Relaxed), |_| {})
        })
        .collect();
    for (i, task) in tasks.iter().enumerate() {
        if i % 10 != 0 {
            task.cancel();
        }
    }
    assert_eq!(pool.lock().jobs.len(), 1000);
    assert!(tickets(pool) <= 2 * 1000 + 32, "stale tickets swept as they built up");
    drop(busy);
    run_until(&mut event_loop, || tasks.iter().all(|t| !t.is_pending()));
    assert_eq!(ran.load(Ordering::Relaxed), 1000);
    assert!(start.elapsed() < Duration::from_secs(2), "took {:?}", start.elapsed());
}

#[test]
fn a_job_panicking_outside_its_work_does_not_cost_a_worker() {
    struct PanicOnDrop;
    impl Drop for PanicOnDrop {
        fn drop(&mut self) {
            panic!("result dropped with nowhere to go");
        }
    }

    let event_loop = event_loop();
    let pool = private_pool(1);
    let (open, wait) = mpsc::channel::<()>();
    spawn_on(
        pool,
        Priority::Normal,
        move || {
            let _ = wait.recv();
            PanicOnDrop
        },
        |_| {},
    );
    // The loop goes: the result is dropped on the worker, and panics.
    drop(event_loop);
    open.send(()).unwrap();

    let (ran, has_run) = mpsc::channel();
    submit_raw(pool, move || ran.send(()).unwrap());
    has_run.recv_timeout(Duration::from_secs(2)).expect("the worker still runs jobs");
    assert_eq!(pool.lock().threads, 1);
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
