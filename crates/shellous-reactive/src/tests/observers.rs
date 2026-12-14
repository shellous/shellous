//! Observers, prop bindings and subscriptions.

use super::*;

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
