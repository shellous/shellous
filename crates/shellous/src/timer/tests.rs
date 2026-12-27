use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use calloop::EventLoop;
use shellous_reactive::{create_root, effect, signal};

use super::*;

fn event_loop() -> EventLoop<'static, ()> {
    let event_loop = EventLoop::try_new().unwrap();
    install(&event_loop.handle());
    event_loop
}

/// Dispatches until `until` holds, for at most two seconds.
fn run_until(event_loop: &mut EventLoop<'static, ()>, mut until: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(2);
    while !until() && Instant::now() < deadline {
        event_loop.dispatch(Some(Duration::from_millis(5)), &mut ()).unwrap();
    }
}

fn run_for(event_loop: &mut EventLoop<'static, ()>, ms: u64) {
    let end = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < end {
        event_loop.dispatch(Some(Duration::from_millis(5)), &mut ()).unwrap();
    }
}

fn counter() -> (Rc<Cell<u32>>, Rc<Cell<u32>>) {
    let count = Rc::new(Cell::new(0));
    (Rc::clone(&count), count)
}

#[test]
fn a_timeout_runs_once_after_its_delay() {
    let mut event_loop = event_loop();
    let (runs, r) = counter();
    let start = Instant::now();
    let timer = timeout(Duration::from_millis(20), move || r.set(r.get() + 1));
    assert!(timer.is_pending());
    run_until(&mut event_loop, || runs.get() > 0);
    assert!(start.elapsed() >= Duration::from_millis(20), "ran early");
    run_for(&mut event_loop, 50);
    assert_eq!(runs.get(), 1);
    assert!(!timer.is_pending());
}

#[test]
fn cancel_stops_a_timeout() {
    let mut event_loop = event_loop();
    let (runs, r) = counter();
    let timer = timeout(Duration::from_millis(10), move || r.set(r.get() + 1));
    timer.cancel();
    assert!(!timer.is_pending());
    run_for(&mut event_loop, 50);
    assert_eq!(runs.get(), 0);
}

#[test]
fn disposing_the_scope_cancels_its_timers() {
    let mut event_loop = event_loop();
    let (runs, r) = counter();
    let r2 = Rc::clone(&r);
    let ((), owner) = create_root(|| {
        timeout(Duration::from_millis(10), move || r.set(r.get() + 1));
        interval(Duration::from_millis(10), move || r2.set(r2.get() + 1));
    });
    owner.dispose();
    run_for(&mut event_loop, 60);
    assert_eq!(runs.get(), 0);
}

#[test]
fn an_interval_repeats_until_cancelled_from_its_own_callback() {
    let mut event_loop = event_loop();
    let (ticks, t) = counter();
    let handle: Rc<Cell<Option<Timeout>>> = Rc::default();
    let h = Rc::clone(&handle);
    let timer = interval(Duration::from_millis(5), move || {
        t.set(t.get() + 1);
        if t.get() == 3 {
            let me = h.take().expect("handle stored");
            me.cancel(); // inside its own callback: must not panic
        }
    });
    handle.set(Some(timer.clone()));
    run_until(&mut event_loop, || ticks.get() >= 3);
    run_for(&mut event_loop, 50);
    assert_eq!(ticks.get(), 3);
    assert!(!timer.is_pending());
}

#[test]
fn writes_in_a_callback_are_batched() {
    let mut event_loop = event_loop();
    let a = signal(0);
    let b = signal(0);
    let (effect_runs, e) = counter();
    effect(move || {
        a.get();
        b.get();
        e.set(e.get() + 1);
    });
    assert_eq!(effect_runs.get(), 1);
    let (done, d) = counter();
    timeout(Duration::from_millis(5), move || {
        a.set(1);
        b.set(1);
        d.set(1);
    });
    run_until(&mut event_loop, || done.get() == 1);
    assert_eq!(effect_runs.get(), 2, "two writes, one rerun");
}

#[test]
fn a_callback_runs_in_its_scope() {
    let mut event_loop = event_loop();
    let (inner_runs, r) = counter();
    let ((), owner) = create_root(|| {
        // Created later, inside the callback: owned by this scope too.
        timeout(Duration::from_millis(5), move || {
            interval(Duration::from_millis(5), move || r.set(r.get() + 1));
        });
    });
    run_until(&mut event_loop, || inner_runs.get() >= 2);
    owner.dispose();
    let seen = inner_runs.get();
    run_for(&mut event_loop, 50);
    assert_eq!(inner_runs.get(), seen, "the nested interval was not disposed");
}

#[test]
fn a_timeout_can_rearm_itself_while_the_loop_runs() {
    fn chain(left: Rc<Cell<u32>>) {
        timeout(Duration::from_millis(2), move || {
            if left.get() > 0 {
                left.set(left.get() - 1);
                chain(left);
            }
        });
    }
    let mut event_loop = event_loop();
    let left = Rc::new(Cell::new(50));
    chain(Rc::clone(&left));
    run_until(&mut event_loop, || left.get() == 0);
    assert_eq!(left.get(), 0);
}

#[test]
fn a_stalled_interval_skips_missed_ticks_and_keeps_its_phase() {
    let start = Instant::now();
    let period = Duration::from_millis(10);
    // Due at start+10, but the loop only got to it at start+37.
    let next = next_tick(start, period, start + Duration::from_millis(37));
    assert_eq!(next, start + Duration::from_millis(40));
    // On time: just the next one.
    let next = next_tick(start, period, start + Duration::from_millis(3));
    assert_eq!(next, start + Duration::from_millis(10));
    // Exactly on a tick: the one after it, never `now` (that would spin).
    let next = next_tick(start, period, start + Duration::from_millis(20));
    assert_eq!(next, start + Duration::from_millis(30));
}

#[test]
#[should_panic(expected = "period must be more than zero")]
fn a_zero_interval_is_refused() {
    let _event_loop = event_loop();
    interval(Duration::ZERO, || {});
}
