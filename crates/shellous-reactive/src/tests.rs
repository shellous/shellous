//! Each test runs on its own thread, so each gets a fresh runtime.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crate::runtime::node_count;
use crate::*;

/// Shared run counter for closures.
fn counter() -> Rc<Cell<u32>> {
    Rc::new(Cell::new(0))
}

#[test]
fn signal_get_set_update() {
    let s = signal(1);
    assert_eq!(s.get(), 1);
    s.set(2);
    assert_eq!(s.get(), 2);
    s.update(|v| *v += 1);
    assert_eq!(s.get(), 3);
    assert_eq!(s.read_only().get(), 3);
}

#[test]
fn effect_runs_once_then_on_change() {
    let s = signal(0);
    let runs = counter();
    let seen = Rc::new(Cell::new(-1));
    effect({
        let (runs, seen) = (runs.clone(), seen.clone());
        move || {
            runs.set(runs.get() + 1);
            seen.set(s.get());
        }
    });
    assert_eq!((runs.get(), seen.get()), (1, 0));
    s.set(5);
    assert_eq!((runs.get(), seen.get()), (2, 5));
}

#[test]
fn set_if_changed_skips_equal_values() {
    let s = signal(1);
    let runs = counter();
    effect({
        let runs = runs.clone();
        move || {
            s.get();
            runs.set(runs.get() + 1);
        }
    });
    assert!(!s.set_if_changed(1));
    assert_eq!(runs.get(), 1);
    assert!(s.set_if_changed(2));
    assert_eq!(runs.get(), 2);
}

#[test]
fn memo_is_lazy_and_cached() {
    let s = signal(2);
    let computes = counter();
    let m = memo({
        let computes = computes.clone();
        move || {
            computes.set(computes.get() + 1);
            s.get() * 10
        }
    });
    assert_eq!(computes.get(), 0, "not computed until read");
    assert_eq!(m.get(), 20);
    assert_eq!(m.get(), 20);
    assert_eq!(computes.get(), 1, "second read is cached");
    s.set(3);
    assert_eq!(computes.get(), 1, "no reader, so no recompute yet");
    assert_eq!(m.get(), 30);
    assert_eq!(computes.get(), 2);
}

#[test]
fn equal_memo_value_stops_propagation() {
    let n = signal(1);
    let is_even = memo(move || n.get() % 2 == 0);
    let runs = counter();
    effect({
        let runs = runs.clone();
        move || {
            is_even.get();
            runs.set(runs.get() + 1);
        }
    });
    n.set(3); // still odd
    assert_eq!(runs.get(), 1);
    n.set(4);
    assert_eq!(runs.get(), 2);
}

#[test]
fn diamond_is_glitch_free() {
    //     a
    //    / \
    //   b   c
    //    \ /
    //  effect
    let a = signal(1);
    let b = memo(move || a.get() + 1);
    let c = memo(move || a.get() * 2);
    let log = Rc::new(RefCell::new(Vec::new()));
    effect({
        let log = log.clone();
        move || log.borrow_mut().push((b.get(), c.get()))
    });
    a.set(10);
    // One run per change, never a mix of old and new values.
    assert_eq!(*log.borrow(), vec![(2, 2), (11, 20)]);
}

#[test]
fn batch_coalesces_writes() {
    let a = signal(0);
    let b = signal(0);
    let runs = counter();
    effect({
        let runs = runs.clone();
        move || {
            a.get();
            b.get();
            runs.set(runs.get() + 1);
        }
    });
    batch(|| {
        a.set(1);
        b.set(1);
        a.set(2);
        assert_eq!(runs.get(), 1, "deferred while batching");
    });
    assert_eq!(runs.get(), 2);
}

#[test]
fn dynamic_dependencies_are_retracked() {
    let use_a = signal(true);
    let a = signal("a");
    let b = signal("b");
    let runs = counter();
    effect({
        let runs = runs.clone();
        move || {
            runs.set(runs.get() + 1);
            if use_a.get() { a.get() } else { b.get() };
        }
    });
    b.set("b2");
    assert_eq!(runs.get(), 1, "b is not read yet");
    use_a.set(false);
    assert_eq!(runs.get(), 2);
    a.set("a2");
    assert_eq!(runs.get(), 2, "a is no longer read");
    b.set("b3");
    assert_eq!(runs.get(), 3);
}

#[test]
fn untrack_does_not_subscribe() {
    let a = signal(0);
    let runs = counter();
    effect({
        let runs = runs.clone();
        move || {
            untrack(|| a.get());
            runs.set(runs.get() + 1);
        }
    });
    a.set(1);
    assert_eq!(runs.get(), 1);
}

#[test]
fn write_in_effect_triggers_other_effects() {
    let source = signal(1);
    let doubled = signal(0);
    effect(move || doubled.set(source.get() * 2));
    let seen = Rc::new(Cell::new(0));
    effect({
        let seen = seen.clone();
        move || seen.set(doubled.get())
    });
    assert_eq!(seen.get(), 2);
    source.set(5);
    assert_eq!(seen.get(), 10);
}

#[test]
fn effect_writing_its_own_dependency_settles() {
    let n = signal(0);
    effect(move || {
        if n.get() < 3 {
            n.update(|v| *v += 1);
        }
    });
    assert_eq!(n.get_untracked(), 3);
}

#[test]
fn disposing_owner_stops_effects_and_runs_cleanups() {
    let s = signal(0);
    let runs = counter();
    let cleaned = counter();
    let ((), owner) = create_root(|| {
        effect({
            let (runs, cleaned) = (runs.clone(), cleaned.clone());
            move || {
                s.get();
                runs.set(runs.get() + 1);
                let cleaned = cleaned.clone();
                on_cleanup(move || cleaned.set(cleaned.get() + 1));
            }
        });
    });
    s.set(1);
    assert_eq!((runs.get(), cleaned.get()), (2, 1), "cleanup runs before each rerun");
    owner.dispose();
    assert_eq!(cleaned.get(), 2, "cleanup runs on dispose");
    s.set(2);
    assert_eq!(runs.get(), 2, "disposed effect does not rerun");
}

#[test]
fn nested_effects_are_disposed_on_rerun() {
    let outer = signal(0);
    let inner = signal(0);
    let inner_runs = counter();
    effect({
        let inner_runs = inner_runs.clone();
        move || {
            outer.get();
            let inner_runs = inner_runs.clone();
            effect(move || {
                inner.get();
                inner_runs.set(inner_runs.get() + 1);
            });
        }
    });
    outer.set(1); // replaces the inner effect
    assert_eq!(inner_runs.get(), 2);
    inner.set(1); // only the current inner effect reruns
    assert_eq!(inner_runs.get(), 3);
}

#[test]
fn disposal_frees_nodes() {
    let before = node_count();
    let ((), owner) = create_root(|| {
        let s = signal(1);
        let m = memo(move || s.get() + 1);
        effect(move || {
            m.get();
        });
    });
    assert_eq!(node_count(), before + 4); // root, signal, memo, effect
    owner.dispose();
    assert_eq!(node_count(), before);
}

#[test]
fn only_affected_effect_reruns_among_many() {
    // The UI case: many widgets, one changes.
    let signals: Vec<_> = (0..1000).map(signal).collect();
    let runs = counter();
    for s in &signals {
        let (s, runs) = (*s, runs.clone());
        effect(move || {
            s.get();
            runs.set(runs.get() + 1);
        });
    }
    assert_eq!(runs.get(), 1000);
    signals[500].set(-1);
    assert_eq!(runs.get(), 1001);
}

#[test]
#[should_panic(expected = "disposed")]
fn reading_disposed_signal_panics() {
    let (s, owner) = create_root(|| signal(1));
    owner.dispose();
    s.get();
}

#[test]
fn unchanged_memo_mid_chain_skips_downstream() {
    let a = signal(1);
    let tens = memo(move || a.get() / 10);
    let downstream_computes = counter();
    let doubled = memo({
        let c = downstream_computes.clone();
        move || {
            c.set(c.get() + 1);
            tens.get() * 2
        }
    });
    let runs = counter();
    effect({
        let runs = runs.clone();
        move || {
            doubled.get();
            runs.set(runs.get() + 1);
        }
    });
    a.set(5); // tens stays 0
    assert_eq!((downstream_computes.get(), runs.get()), (1, 1));
    a.set(25); // tens becomes 2
    assert_eq!((downstream_computes.get(), runs.get()), (2, 2));
}

/// `cargo test --release -p shellous-reactive -- --ignored --nocapture`
#[test]
#[ignore = "timing, not correctness"]
fn timing() {
    use std::time::Instant;

    let signals: Vec<_> = (0..10_000).map(signal).collect();
    let t = Instant::now();
    for s in &signals {
        let s = *s;
        effect(move || {
            std::hint::black_box(s.get());
        });
    }
    let create = t.elapsed();

    let t = Instant::now();
    for _ in 0..100_000 {
        signals[42].update(|v| *v += 1);
    }
    let set = t.elapsed();

    let t = Instant::now();
    batch(|| {
        for s in &signals {
            s.update(|v| *v += 1);
        }
    });
    let batch_all = t.elapsed();

    println!("create 10k signal+effect pairs: {create:?}");
    println!("set one signal (1 effect reruns): {:?} per set", set / 100_000);
    println!("batch-update all 10k (10k effects rerun): {batch_all:?}");
}
