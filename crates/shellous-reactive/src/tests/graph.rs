//! The graph: what reruns, edges kept consistent, timing.

use super::*;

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
