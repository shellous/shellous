//! Signals, effects, memos, batching and untracked reads.

use super::*;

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
