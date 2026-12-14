//! What things cost: reactive work, invalidations and allocations per frame.

use super::*;

#[test]
fn static_props_create_no_graph_nodes() {
    let before = graph_stats();
    let ui = Ui::new(row().width(10).padding(2).background(RED).child(text("x").color(BLUE)));
    let after = graph_stats();
    assert_eq!(
        (after.effects, after.bindings, after.memos),
        (before.effects, before.bindings, before.memos)
    );
    drop(ui);
}

#[test]
fn signal_prop_is_one_binding_and_closure_prop_one_effect() {
    let color = signal(RED);
    let before = graph_stats();
    let _a = Ui::new(row().background(color));
    let mid = graph_stats();
    assert_eq!((mid.bindings - before.bindings, mid.effects - before.effects), (1, 0));

    let _b = Ui::new(row().background(move || color.get()));
    let after = graph_stats();
    assert_eq!((after.bindings - mid.bindings, after.effects - mid.effects), (0, 1));
}

#[test]
fn many_writes_in_a_batch_invalidate_once() {
    let width = signal(0u32);
    let color = signal(RED);
    let calls = counter();
    let mut ui = Ui::new(row().child(rect().width(width).background(color)));
    ui.on_invalidate({
        let calls = calls.clone();
        move || calls.set(calls.get() + 1)
    });
    frame(&mut ui);
    batch(|| {
        for i in 0..100 {
            width.set(i);
            color.set(if i % 2 == 0 { RED } else { BLUE });
        }
    });
    assert_eq!(calls.get(), 1);
    // Unbatched writes before the next frame do not invalidate again either.
    width.set(5);
    assert_eq!(calls.get(), 1);
    frame(&mut ui);
    width.set(6);
    assert_eq!(calls.get(), 2, "first change after a frame");
}

#[test]
fn animation_frames_do_no_reactive_work() {
    let on = signal(false);
    let mut ui = Ui::new(row().background((move || if on.get() { RED } else { BLUE }).spring()));
    let t0 = Instant::now();
    first(&mut ui, t0, 0);
    on.set(true);
    first(&mut ui, t0, 0);
    let runs = graph_stats().runs;
    for i in 1..10 {
        first(&mut ui, t0, i * 8);
    }
    assert!(ui.is_animating());
    assert_eq!(graph_stats().runs, runs, "no effect or binding ran during the animation");
}

#[test]
fn animation_frames_do_not_allocate() {
    let on = signal(false);
    let mut ui = Ui::new(
        row()
            .child(
                rect().width(30).background((move || if on.get() { RED } else { BLUE }).spring()),
            )
            .child(
                rect().width(30).translate_y((move || if on.get() { 4.0 } else { 0.0 }).spring()),
            ),
    );
    let t0 = Instant::now();
    first(&mut ui, t0, 0);
    on.set(true);
    // Warm up: the first frames may grow reused buffers.
    for i in 0..3 {
        first(&mut ui, t0, i * 8);
    }
    let ((), allocs) = count_allocs(|| {
        for i in 3..10 {
            first(&mut ui, t0, i * 8);
        }
    });
    assert!(ui.is_animating());
    assert_eq!(allocs, 0, "steady-state animation frames allocate nothing");
}

#[test]
fn layout_frames_do_not_allocate() {
    let width = signal(10u32);
    let mut ui = Ui::new(row().gap(4).child(rect().width(width).background(RED)).child(
        column().child(rect().height(4).background(BLUE)).child(rect().height(4).background(BLUE)),
    ));
    frame(&mut ui);
    width.set(11);
    frame(&mut ui);
    let ((), allocs) = count_allocs(|| {
        for i in 12..20 {
            width.set(i);
            // Not `frame()`: copying the damage out would allocate.
            ui.paint(BAR, 1.0, |_, _, _| ());
        }
    });
    assert_eq!(allocs, 0, "relayout and rebuild reuse their buffers");
}
