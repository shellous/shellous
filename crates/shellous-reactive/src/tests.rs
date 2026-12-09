//! Each test runs on its own thread, so each gets a fresh runtime.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crate::runtime::{edge_counts, node_count};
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
            if use_a.get() {
                a.get()
            } else {
                b.get()
            };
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

    let theme = signal(0u32);
    for _ in 0..1000 {
        effect(move || {
            std::hint::black_box(theme.get());
        });
    }
    let t = Instant::now();
    for _ in 0..100 {
        theme.update(|v| *v += 1);
    }
    let fan_out = t.elapsed() / 100;

    println!("create 10k signal+effect pairs: {create:?}");
    println!("set one signal (1 effect reruns): {:?} per set", set / 100_000);
    println!("batch-update all 10k (10k effects rerun): {batch_all:?}");
    println!("1 signal -> 1k effects, all rerun: {fan_out:?} per set");
}

#[test]
fn stable_reruns_keep_edges() {
    let a = signal(0);
    let b = signal(0);
    let runs = counter();
    effect({
        let runs = runs.clone();
        move || {
            a.get();
            b.get();
            a.get(); // duplicate read is not a second edge
            runs.set(runs.get() + 1);
        }
    });
    let edges = edge_counts();
    assert_eq!(edges, (2, 2));
    for i in 1..=1000 {
        a.set(i);
    }
    assert_eq!(runs.get(), 1001);
    assert_eq!(edge_counts(), edges);
}

#[test]
fn reordered_and_dropped_sources_are_retracked() {
    let flip = signal(false);
    let a = signal(0);
    let b = signal(0);
    let c = signal(0);
    let runs = counter();
    effect({
        let runs = runs.clone();
        move || {
            runs.set(runs.get() + 1);
            if flip.get() {
                b.get();
                a.get();
            } else {
                a.get();
                b.get();
                c.get();
            }
        }
    });
    assert_eq!(edge_counts(), (4, 4));
    flip.set(true);
    assert_eq!(edge_counts(), (3, 3), "c dropped, a/b reordered");
    c.set(1);
    assert_eq!(runs.get(), 2, "dropped source no longer reruns the effect");
    a.set(1);
    b.set(1);
    assert_eq!(runs.get(), 4);
    flip.set(false);
    c.set(2);
    assert_eq!(runs.get(), 6, "c tracked again");
    assert_eq!(edge_counts(), (4, 4));
}

#[test]
fn disposing_a_source_keeps_edges_consistent() {
    let keep = signal(0);
    let ((gone, runs), owner) = create_root(|| {
        let gone = signal(0);
        let runs = counter();
        (gone, runs)
    });
    effect({
        let runs = runs.clone();
        move || {
            runs.set(runs.get() + 1);
            if gone.is_alive() {
                gone.get();
            }
            keep.get();
        }
    });
    owner.dispose();
    let (sources, subscribers) = edge_counts();
    assert_eq!(sources, subscribers);
    keep.set(1);
    assert_eq!(runs.get(), 2);
    assert_eq!(edge_counts(), (1, 1));
}

#[test]
fn observer_notifies_once_and_only_on_real_change() {
    let s = signal(1);
    let parity = memo(move || s.get() % 2);
    let hits = counter();
    let observer = Observer::new({
        let hits = hits.clone();
        move || hits.set(hits.get() + 1)
    });
    observer.track(|| parity.get());
    s.set(3); // parity unchanged
    assert_eq!(hits.get(), 0);
    s.set(4);
    assert_eq!(hits.get(), 1);
    s.set(6); // not retracked yet, but still subscribed: parity unchanged
    assert_eq!(hits.get(), 1);
    s.set(7);
    assert_eq!(hits.get(), 1, "notified once until tracked again");
    observer.track(|| parity.get());
    s.set(8);
    assert_eq!(hits.get(), 2);
    observer.dispose();
    s.set(9);
    assert_eq!(hits.get(), 2);
}

#[test]
fn observer_retracks_and_is_not_owned() {
    let a = signal(0);
    let b = signal(0);
    let hits = counter();
    let (observer, owner) = create_root(|| {
        Observer::new({
            let hits = hits.clone();
            move || hits.set(hits.get() + 1)
        })
    });
    owner.dispose();
    assert!(observer.is_alive(), "observers ignore the current owner");
    observer.track(|| a.get());
    observer.track(|| b.get());
    a.set(1);
    assert_eq!(hits.get(), 0, "a is no longer tracked");
    b.set(1);
    assert_eq!(hits.get(), 1);
}

#[test]
fn prop_bind_static_and_dynamic() {
    let seen = Rc::new(RefCell::new(Vec::new()));
    let push = |seen: &Rc<RefCell<Vec<u32>>>| {
        let seen = seen.clone();
        move |v| seen.borrow_mut().push(v)
    };
    let before = node_count();
    assert!(IntoProp::<u32, _>::into_prop(5u32).bind(push(&seen)).is_none());
    assert_eq!(node_count(), before, "static props create no nodes");

    let n = signal(1u32);
    n.into_prop().bind(push(&seen));
    (move || n.get() * 10).into_prop().bind(push(&seen));
    n.set(2);
    assert_eq!(*seen.borrow(), vec![5, 1, 10, 2, 20]);
}

#[test]
fn subscribe_calls_now_and_on_each_change() {
    let s = signal(1);
    let seen = Rc::new(RefCell::new(Vec::new()));
    s.subscribe({
        let seen = seen.clone();
        move |v| seen.borrow_mut().push(*v)
    });
    s.set(2);
    s.set(3);
    assert_eq!(*seen.borrow(), vec![1, 2, 3]);
}

#[test]
fn subscribe_never_tracks_or_rewires() {
    let source = signal(0);
    let other = signal(0);
    let calls = counter();
    source.subscribe({
        let calls = calls.clone();
        move |_| {
            other.get(); // read inside: must not become a dependency
            calls.set(calls.get() + 1);
        }
    });
    let edges = edge_counts();
    other.set(1);
    assert_eq!(calls.get(), 1, "reads inside the callback are untracked");
    source.set(1);
    assert_eq!(calls.get(), 2);
    assert_eq!(edge_counts(), edges, "a run changes no edges");
}

#[test]
fn subscribe_costs_one_binding_and_no_effect() {
    let before = graph_stats();
    let s = signal(0);
    s.subscribe(|_| {});
    let after = graph_stats();
    assert_eq!((after.bindings - before.bindings, after.effects - before.effects), (1, 0));
}

#[test]
fn memo_subscription_skips_unchanged_values() {
    let n = signal(1);
    let parity = memo(move || n.get() % 2);
    let calls = counter();
    parity.subscribe({
        let calls = calls.clone();
        move |_| calls.set(calls.get() + 1)
    });
    n.set(3); // parity unchanged
    assert_eq!(calls.get(), 1);
    n.set(4);
    assert_eq!(calls.get(), 2);
}

#[test]
fn subscription_is_disposed_with_its_owner() {
    let s = signal(0);
    let calls = counter();
    let (binding, owner) = create_root(|| {
        let calls = calls.clone();
        s.subscribe(move |_| calls.set(calls.get() + 1))
    });
    owner.dispose();
    assert!(!binding.is_alive());
    s.set(1);
    assert_eq!(calls.get(), 1, "only the initial call");
}

#[test]
fn batched_writes_call_subscriber_once() {
    let s = signal(0);
    let calls = counter();
    s.subscribe({
        let calls = calls.clone();
        move |_| calls.set(calls.get() + 1)
    });
    batch(|| (1..=100).for_each(|i| s.set(i)));
    assert_eq!(calls.get(), 2, "initial + one for the whole batch");
}

#[test]
fn detached_outlives_the_current_owner() {
    let ((inner, nested), owner) = create_root(|| (detached(|| signal(1)), signal(2)));
    owner.dispose();
    assert!(!nested.is_alive());
    assert!(inner.is_alive());
    assert_eq!(inner.get(), 1);
}

#[test]
fn stored_value_is_not_tracked() {
    let stored = StoredValue::new(5);
    let runs = counter();
    effect({
        let runs = Rc::clone(&runs);
        move || {
            stored.with(|_| ());
            runs.set(runs.get() + 1);
        }
    });
    assert_eq!(stored.get(), 5);
    assert_eq!(runs.get(), 1);
}

#[test]
fn toggle_flips_a_bool() {
    let open = signal(false);
    open.toggle();
    assert!(open.get());
    open.toggle();
    assert!(!open.get());
}
