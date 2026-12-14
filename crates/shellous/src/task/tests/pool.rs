//! The worker pools: parallelism, priorities, tickets and cancellation.

use super::*;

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
