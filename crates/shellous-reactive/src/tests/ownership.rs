//! Owners: disposal, cleanups, nested effects, detached scopes.

use super::*;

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
#[should_panic(expected = "disposed")]
fn reading_disposed_signal_panics() {
    let (s, owner) = create_root(|| signal(1));
    owner.dispose();
    s.get();
}

#[test]
fn detached_outlives_the_current_owner() {
    let ((inner, nested), owner) = create_root(|| (detached(|| signal(1)), signal(2)));
    owner.dispose();
    assert!(!nested.is_alive());
    assert!(inner.is_alive());
    assert_eq!(inner.get(), 1);
}
