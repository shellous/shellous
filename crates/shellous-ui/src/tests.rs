use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use shellous_reactive::{batch, effect, graph_stats, memo, signal};
use shellous_gfx::Quad;
use shellous_types::{Rect, Rgba, Size};

use crate::*;

const RED: Rgba = Rgba::hex(0xff0000ff);
const BLUE: Rgba = Rgba::hex(0x0000ffff);
const BAR: Size = Size::new(200, 32);

// --- Allocation counting (this test binary only) -------------------------

struct CountingAlloc;

thread_local! {
    /// `Some(n)` while counting on this thread.
    static ALLOCS: Cell<Option<usize>> = const { Cell::new(None) };
}

fn note_alloc() {
    let _ = ALLOCS.try_with(|c| {
        if let Some(n) = c.get() {
            c.set(Some(n + 1));
        }
    });
}

// SAFETY: forwards to the system allocator; only counts calls.
unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        note_alloc();
        // SAFETY: same contract as the caller's.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: same contract as the caller's.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        note_alloc();
        // SAFETY: same contract as the caller's.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

/// Runs `f` and counts heap allocations it made on this thread.
fn count_allocs<R>(f: impl FnOnce() -> R) -> (R, usize) {
    ALLOCS.with(|c| c.set(Some(0)));
    let result = f();
    let n = ALLOCS.with(|c| c.replace(None)).unwrap_or(0);
    (result, n)
}

// --- Helpers ------------------------------------------------------------

/// Owned copy of [`Damage`], for assertions.
#[derive(Debug, Clone, PartialEq)]
enum D {
    None,
    Partial(Vec<Rect>),
    Full,
}

fn own(d: Damage<'_>) -> D {
    match d {
        Damage::None => D::None,
        Damage::Partial(r) => D::Partial(r.to_vec()),
        Damage::Full => D::Full,
    }
}

fn frame(ui: &mut Ui) -> D {
    ui.paint(BAR, 1.0, |_, d, _| own(d))
}

fn rects(ui: &mut Ui, scale: f64) -> Vec<[f32; 4]> {
    ui.paint(BAR, scale, |q, _, _| q.iter().map(|q| q.rect).collect())
}

fn counter() -> Rc<Cell<u32>> {
    Rc::new(Cell::new(0))
}

/// Paints at `t0 + ms`.
fn at<R>(ui: &mut Ui, t0: Instant, ms: u64, f: impl FnOnce(&[shellous_gfx::Quad]) -> R) -> R {
    ui.paint_at(t0 + Duration::from_millis(ms), BAR, 1.0, |q, _, _| f(q))
}

fn first(ui: &mut Ui, t0: Instant, ms: u64) -> shellous_gfx::Quad {
    at(ui, t0, ms, |q| q[0])
}

const LINEAR_100: Transition = Transition::tween(Duration::from_millis(100), Easing::Linear);

// --- Layout and damage ----------------------------------------------------

#[test]
fn row_lays_out_children_with_padding_gap_and_spacer() {
    let mut ui = Ui::new(
        row()
            .padding(4)
            .gap(8)
            .background(BLUE)
            .child(rect().width(24).background(RED))
            .child(spacer())
            .child(rect().width(pct(10.0)).background(RED)),
    );
    let r = rects(&mut ui, 1.0);
    assert_eq!(r[0], [0.0, 0.0, 200.0, 32.0], "root fills the surface");
    assert_eq!(r[1], [4.0, 4.0, 24.0, 24.0], "children stretch to the padded height");
    assert_eq!(r[2], [196.0 - 19.0, 4.0, 19.0, 24.0], "10% of the content box, at the end");
}

#[test]
fn padding_takes_tuples() {
    let mut ui = Ui::new(row().padding((10, 2)).child(rect().width(5).background(RED)));
    assert_eq!(rects(&mut ui, 1.0)[0], [10.0, 2.0, 5.0, 28.0]);
}

#[test]
fn quads_scale_and_snap_to_pixels() {
    let mut ui = Ui::new(row().child(rect().size(10.5, 10).background(RED)));
    // 10.5 * 1.5 = 15.75, snapped to 16.
    assert_eq!(rects(&mut ui, 1.5)[0], [0.0, 0.0, 16.0, 15.0]);
}

#[test]
fn first_frame_is_full_then_nothing() {
    let mut ui = Ui::new(row().background(BLUE));
    assert_eq!(frame(&mut ui), D::Full);
    assert_eq!(frame(&mut ui), D::None);
    assert_eq!(ui.stats().rebuilds, 1, "no work without a change");
}

#[test]
fn paint_change_patches_in_place_and_damages_only_that_node() {
    let color = signal(RED);
    let mut ui = Ui::new(
        row().child(rect().width(20).background(BLUE)).child(rect().width(20).background(color)),
    );
    frame(&mut ui);
    let before = ui.stats();

    color.set(BLUE);
    let damage = frame(&mut ui);

    let after = ui.stats();
    assert_eq!(after.layouts, before.layouts, "no layout");
    assert_eq!(after.rebuilds, before.rebuilds, "no display list rebuild");
    assert_eq!(after.patches, before.patches + 1, "patched in place");
    assert_eq!(damage, D::Partial(vec![Rect::new(19, 0, 22, 32)]));
}

#[test]
fn setting_equal_value_does_nothing() {
    let color = signal(RED);
    let mut ui = Ui::new(row().background(color));
    frame(&mut ui);
    let before = ui.stats();
    color.set(RED);
    assert_eq!(frame(&mut ui), D::None);
    assert_eq!(ui.stats(), before, "not even an invalidation");
}

#[test]
fn layout_change_relayouts_and_moves_siblings() {
    let width = signal(20u32);
    let mut ui = Ui::new(
        row().child(rect().width(width).background(RED)).child(rect().width(20).background(BLUE)),
    );
    frame(&mut ui);
    let layouts = ui.stats().layouts;
    width.set(30);
    let r = rects(&mut ui, 1.0);
    assert_eq!(ui.stats().layouts, layouts + 1);
    assert_eq!(r[1][0], 30.0, "sibling moved");
}

#[test]
fn translate_moves_subtree_by_patching() {
    let dx = signal(0.0f32);
    let mut ui = Ui::new(row().child(
        rect().translate_x(dx).width(20).background(RED).child(rect().size(5, 5).background(BLUE)),
    ));
    frame(&mut ui);
    let before = ui.stats();
    dx.set(10.0);
    let r = rects(&mut ui, 1.0);
    assert_eq!((ui.stats().layouts, ui.stats().rebuilds), (before.layouts, before.rebuilds));
    assert_eq!((r[0][0], r[1][0]), (10.0, 10.0), "child follows parent");
}

#[test]
fn opacity_multiplies_down_the_tree() {
    let mut ui = Ui::new(row().opacity(0.5).child(rect().width(10).opacity(0.5).background(Rgba::WHITE)));
    assert_eq!(ui.paint(BAR, 1.0, |q, _, _| q[0].color[3]), 0.25);
}

#[test]
fn change_in_one_subtree_leaves_the_other_alone() {
    let width = signal(10u32);
    let mut ui = Ui::new(
        row()
            .child(row().child(rect().width(width)).child(rect().width(5)).child(rect().width(5)))
            .child(row().child(rect().width(5)).child(rect().width(5)).child(rect().width(5))),
    );
    frame(&mut ui);
    let before = ui.stats();
    width.set(20);
    frame(&mut ui);
    let after = ui.stats();
    // The leaf and its row; the root always fills and is never measured.
    assert_eq!(after.measured - before.measured, 2);
    // Root, left row, its 3 leaves, right row (shifted). Frames are
    // parent-relative, so the right row's leaves are skipped.
    assert_eq!(after.arranged - before.arranged, 6);
}

#[test]
fn zstack_overlays_children() {
    let mut ui = Ui::new(
        zstack()
            .align(Align::Center)
            .child(rect().size(40, 20).background(BLUE))
            .child(rect().size(10, 10).background(RED)),
    );
    let r = rects(&mut ui, 1.0);
    assert_eq!(r[0], [80.0, 6.0, 40.0, 20.0]);
    assert_eq!(r[1], [95.0, 11.0, 10.0, 10.0], "centered on top of the first");
}

#[test]
fn grow_follows_parent_main_axis() {
    let mut ui = Ui::new(column().child(rect().height(4).background(RED)).child(spacer().background(BLUE)));
    assert_eq!(rects(&mut ui, 1.0)[1], [0.0, 4.0, 200.0, 28.0], "spacer fills the column's height");
}

#[test]
fn opaque_root_is_detected() {
    assert!(Ui::new(row().background(RED)).is_opaque());
    assert!(!Ui::new(row().background(RED).radius(4)).is_opaque());
    assert!(!Ui::new(row().background(RED).radius(Corners::bottom(4.0))).is_opaque(), "one round corner");
    assert!(!Ui::new(row().background(Rgba::new(1.0, 0.0, 0.0, 0.5))).is_opaque());
    assert!(!Ui::new(row()).is_opaque());
}

#[test]
fn corner_radii_reach_the_quad_scaled() {
    let mut ui = Ui::new(row().background(RED).radius((1, 2, 3, 4)));
    let data = ui.paint(BAR, 2.0, |q, _, _| q[0].data);
    assert_eq!(data, [2.0, 4.0, 6.0, 8.0], "top-left, top-right, bottom-right, bottom-left, buffer pixels");

    let mut ui = Ui::new(row().background(RED).radius(Corners::top(5.0)));
    assert_eq!(ui.paint(BAR, 1.0, |q, _, _| q[0].data), [5.0, 5.0, 0.0, 0.0]);
}

#[test]
fn fillet_paints_one_corner_piece() {
    let mut ui = Ui::new(
        zstack()
            .align(Align::Start)
            .child(fillet(Corner::TopRight, 10).background(RED).align_self((Align::End, Align::Start))),
    );
    let q = ui.paint(BAR, 1.5, |q, _, _| q[0]);
    assert_eq!(q.kind, Quad::FILLET);
    assert_eq!(q.data[0], 1.0, "top-right");
    assert_eq!(q.rect, [285.0, 0.0, 15.0, 15.0], "placed by align_self, snapped to buffer pixels");
    assert!(!Ui::new(fillet(Corner::TopLeft, 10).background(RED)).is_opaque());
}

#[test]
fn input_region_covers_painted_and_interactive_nodes() {
    let wide = signal(false);
    let mut ui = Ui::new(
        zstack()
            .align(Align::Start)
            // Painted, with a painted child inside it: one rect.
            .child(
                row()
                    .size(move || if wide.get() { 60 } else { 40 }, 20)
                    .background(RED)
                    .child(rect().size(10, 10).background(BLUE)),
            )
            // Transparent but clickable.
            .child(rect().size(10, 10).align_self((Align::End, Align::Start)).on_click(|| {}))
            // Transparent, no handlers: not part of the region.
            .child(rect().size(30, 30).align_self((Align::Center, Align::End))),
    );
    ui.paint(BAR, 1.0, |_, _, _| ());
    let region = ui.input_region_changed().map(<[Rect]>::to_vec);
    assert_eq!(region, Some(vec![Rect::new(0, 0, 40, 20), Rect::new(190, 0, 10, 10)]));
    assert_eq!(ui.input_region_changed(), None, "unchanged");

    wide.set(true);
    ui.paint(BAR, 1.0, |_, _, _| ());
    assert_eq!(ui.input_region_changed().map(|r| r[0]), Some(Rect::new(0, 0, 60, 20)), "follows layout");

    // A view that paints nothing is click-through, said once.
    let mut empty = Ui::new(zstack());
    empty.paint(BAR, 1.0, |_, _, _| ());
    assert_eq!(empty.input_region_changed(), Some(&[][..]));
    assert_eq!(empty.input_region_changed(), None);
}

#[test]
fn corner_radii_animate_together() {
    let round = signal(false);
    let mut ui = Ui::new(
        row().background(RED).radius((move || if round.get() { Corners::top(10.0) } else { Corners::ZERO }).animate(LINEAR_100)),
    );
    let t0 = Instant::now();
    assert_eq!(first(&mut ui, t0, 0).data, [0.0; 4]);
    round.set(true);
    first(&mut ui, t0, 0); // starts the animation
    let mid = first(&mut ui, t0, 50).data;
    assert!((mid[0] - 5.0).abs() < 0.5 && mid[0] == mid[1], "top corners halfway: {mid:?}");
    assert_eq!((mid[2], mid[3]), (0.0, 0.0), "bottom corners stay square");
    assert_eq!(first(&mut ui, t0, 150).data, [10.0, 10.0, 0.0, 0.0]);
}

// --- Input ------------------------------------------------------------------

#[test]
fn hover_enters_and_leaves_nested_nodes() {
    let log = Rc::new(RefCell::new(Vec::new()));
    let tag = |name: &'static str| {
        let log = log.clone();
        move |h: bool| log.borrow_mut().push((name, h))
    };
    let mut ui = Ui::new(
        row().on_hover(tag("row")).child(rect().width(20).on_hover(tag("box"))).child(rect().width(20)),
    );
    frame(&mut ui);
    ui.pointer_move(5.0, 5.0);
    ui.pointer_move(30.0, 5.0);
    ui.pointer_leave();
    assert_eq!(*log.borrow(), vec![("row", true), ("box", true), ("box", false), ("row", false)]);
}

/// A `show`/`each` fragment drawn after a sibling covers it, but must not
/// swallow clicks or hover when none of its own children is under the
/// pointer (the bar's workspace pills sit under a `show` badge).
#[test]
fn fragments_do_not_hide_siblings_from_hits() {
    let clicks = Rc::new(Cell::new(0));
    let hovered = signal(false);
    let badge = signal(false);
    let c = clicks.clone();
    let mut ui = Ui::new(
        zstack()
            .child(
                rect()
                    .size(30, 20)
                    .on_click(move || c.set(c.get() + 1))
                    .on_hover(move |h| hovered.set(h)),
            )
            .child(show(badge, || rect().size(6, 6).on_click(|| {})))
            .child(each(signal(Vec::<u32>::new()), |n| *n, |_| rect())),
    );
    frame(&mut ui);
    ui.pointer_move(15.0, 10.0);
    assert!(hovered.get_untracked());
    assert!(ui.pointer_button(0x110, true));
    assert_eq!(clicks.get(), 1);

    // With the badge shown, a click on it goes to the badge, elsewhere to
    // the pill.
    badge.set(true);
    frame(&mut ui);
    ui.pointer_move(2.0, 2.0);
    assert!(ui.pointer_button(0x110, true));
    assert_eq!(clicks.get(), 1);
    ui.pointer_move(20.0, 15.0);
    assert!(ui.pointer_button(0x110, true));
    assert_eq!(clicks.get(), 2);
}

#[test]
fn click_goes_to_topmost_handler() {
    let hits = Rc::new(Cell::new((0, 0)));
    let (outer, inner) = (hits.clone(), hits.clone());
    let mut ui = Ui::new(
        row()
            .on_click(move || outer.set((outer.get().0 + 1, outer.get().1)))
            .child(rect().width(20).on_click(move || inner.set((inner.get().0, inner.get().1 + 1)))),
    );
    frame(&mut ui);
    ui.pointer_move(5.0, 5.0);
    assert!(ui.pointer_button(0x110, true));
    assert!(!ui.pointer_button(0x110, false), "release is not a click");
    ui.pointer_move(50.0, 5.0);
    assert!(ui.pointer_button(0x110, true));
    assert_eq!(hits.get(), (1, 1));
}

#[test]
fn hover_rechecks_after_layout_moves_nodes() {
    let shift = signal(0u32);
    let hovered = signal(false);
    let mut ui = Ui::new(
        row().child(rect().width(shift)).child(rect().width(20).on_hover(move |h| hovered.set(h))),
    );
    frame(&mut ui);
    ui.pointer_move(5.0, 5.0);
    assert!(hovered.get_untracked());
    shift.set(50); // the box moves away from the still pointer
    frame(&mut ui);
    ui.refresh_hover();
    assert!(!hovered.get_untracked());
}

// --- What things cost -----------------------------------------------------

#[test]
fn static_props_create_no_graph_nodes() {
    let before = graph_stats();
    let ui = Ui::new(row().width(10).padding(2).background(RED).child(text("x").color(BLUE)));
    let after = graph_stats();
    assert_eq!((after.effects, after.bindings, after.memos), (before.effects, before.bindings, before.memos));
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
            .child(rect().width(30).background((move || if on.get() { RED } else { BLUE }).spring()))
            .child(rect().width(30).translate_y((move || if on.get() { 4.0 } else { 0.0 }).spring())),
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
    let mut ui = Ui::new(
        row().gap(4).child(rect().width(width).background(RED)).child(
            column().child(rect().height(4).background(BLUE)).child(rect().height(4).background(BLUE)),
        ),
    );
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

// --- Animation --------------------------------------------------------------

#[test]
fn initial_value_does_not_animate() {
    let mut ui = Ui::new(row().background(RED).opacity(animated(0.5, LINEAR_100)));
    assert_eq!(first(&mut ui, Instant::now(), 0).color[3], 0.5);
    assert!(!ui.is_animating());
}

#[test]
fn tween_moves_opacity_without_layout() {
    let opacity = signal(1.0f32);
    let mut ui = Ui::new(row().background(Rgba::WHITE).opacity(animated(opacity, LINEAR_100)));
    let t0 = Instant::now();
    first(&mut ui, t0, 0);
    let layouts = ui.stats().layouts;

    opacity.set(0.0);
    assert!(ui.is_animating());
    assert_eq!(first(&mut ui, t0, 10).color[3], 1.0, "starts on the frame after the change");
    assert!((first(&mut ui, t0, 60).color[3] - 0.5).abs() < 1e-4, "halfway at 50 ms");
    assert_eq!(at(&mut ui, t0, 110, |q| q.len()), 0, "fully transparent: nothing drawn");
    assert!(!ui.is_animating());
    assert_eq!(ui.stats().layouts, layouts);
}

#[test]
fn background_fades_in_from_nothing() {
    let shown = signal(false);
    let mut ui = Ui::new(row().child(
        rect()
            .width(10)
            .background(animated(move || if shown.get() { RED } else { Rgba::TRANSPARENT }, LINEAR_100)),
    ));
    let t0 = Instant::now();
    at(&mut ui, t0, 0, |_| ());
    shown.set(true);
    first(&mut ui, t0, 0);
    let alpha = first(&mut ui, t0, 50).color[3];
    assert!(alpha > 0.4 && alpha < 0.6, "alpha {alpha}");
}

#[test]
fn retarget_continues_from_current_value() {
    let x = signal(0.0f32);
    let mut ui = Ui::new(row().child(rect().width(10).background(RED).translate_x(x.animate(LINEAR_100))));
    let t0 = Instant::now();
    first(&mut ui, t0, 0);
    x.set(100.0);
    first(&mut ui, t0, 0);
    assert_eq!(first(&mut ui, t0, 50).rect[0], 50.0);
    x.set(0.0);
    assert_eq!(first(&mut ui, t0, 50).rect[0], 50.0, "no jump on retarget");
    assert_eq!(first(&mut ui, t0, 150).rect[0], 0.0);
    assert!(!ui.is_animating());
}

#[test]
fn width_animation_moves_siblings() {
    let wide = signal(false);
    let mut ui = Ui::new(
        row()
            .child(rect().width(animated(move || if wide.get() { 40 } else { 20 }, LINEAR_100)).background(RED))
            .child(rect().width(10).background(BLUE)),
    );
    let t0 = Instant::now();
    at(&mut ui, t0, 0, |_| ());
    wide.set(true);
    at(&mut ui, t0, 0, |_| ());
    assert_eq!(at(&mut ui, t0, 50, |q| q[1].rect[0]), 30.0);
}

#[test]
fn same_target_is_noop_and_unanimatable_change_jumps() {
    let width = signal(Length::Px(10.0));
    let mut ui = Ui::new(row().align(Align::Start).child(
        rect().width(animated(width, LINEAR_100)).height(10).background(RED),
    ));
    let t0 = Instant::now();
    first(&mut ui, t0, 0);
    width.set(Length::Px(50.0));
    first(&mut ui, t0, 0);
    assert_eq!(first(&mut ui, t0, 50).rect[2], 30.0);
    width.set(Length::Px(50.0));
    assert_eq!(first(&mut ui, t0, 75).rect[2], 40.0, "same target does not restart");
    width.set(Length::Fit);
    assert!(!ui.is_animating(), "Fit cannot interpolate: it jumps and stops the motion");
    assert_eq!(at(&mut ui, t0, 80, |q| q.len()), 0, "an empty box fits to zero width");
}

#[test]
fn spring_hover_settles_exactly_and_stops() {
    let hovered = signal(false);
    let mut ui = Ui::new(row().child(
        rect()
            .width(20)
            .background((move || if hovered.get() { RED } else { BLUE }).spring())
            .on_hover(move |h| hovered.set(h)),
    ));
    let t0 = Instant::now();
    first(&mut ui, t0, 0);
    ui.pointer_move(5.0, 5.0);
    let mut frames = 0;
    while ui.is_animating() {
        frames += 1;
        assert!(frames < 120, "spring never settled");
        first(&mut ui, t0, frames * 8);
    }
    assert_eq!(first(&mut ui, t0, frames * 8 + 8).color, [1.0, 0.0, 0.0, 1.0]);
    assert!(frames > 5, "it did animate ({frames} frames)");
}

#[test]
fn animation_start_invalidates_once() {
    let x = signal(0.0f32);
    let calls = counter();
    let mut ui = Ui::new(row().child(rect().width(5).background(RED).translate_x(x.spring())));
    ui.on_invalidate({
        let calls = calls.clone();
        move || calls.set(calls.get() + 1)
    });
    frame(&mut ui);
    x.set(10.0);
    x.set(20.0); // retarget before the next frame
    assert_eq!(calls.get(), 1);
}

// --- Dynamic UI -------------------------------------------------------------

#[test]
fn show_builds_and_disposes_its_scope() {
    let visible = signal(false);
    let inner_effects = counter();
    let mut ui = Ui::new(row().child(show(visible, {
        let inner_effects = inner_effects.clone();
        move || {
            let inner_effects = inner_effects.clone();
            effect(move || inner_effects.set(inner_effects.get() + 1));
            rect().width(10).background(RED)
        }
    })));
    assert_eq!(rects(&mut ui, 1.0).len(), 0);
    let baseline = graph_stats();

    visible.set(true);
    assert_eq!(rects(&mut ui, 1.0).len(), 1);
    assert_eq!(inner_effects.get(), 1);
    assert!(graph_stats().effects > baseline.effects);

    visible.set(false);
    let damage = frame(&mut ui);
    assert_eq!(damage, D::Partial(vec![Rect::new(0, 0, 11, 32)]), "the removed box is damaged");
    let after = graph_stats();
    assert_eq!((after.effects, after.roots), (baseline.effects, baseline.roots), "scope disposed");
}

#[test]
fn either_switches_branches() {
    let on = signal(true);
    let mut ui = Ui::new(row().child(either(
        on,
        || rect().width(10).background(RED),
        || rect().width(20).background(BLUE),
    )));
    assert_eq!(ui.paint(BAR, 1.0, |q, _, _| q[0].rect[2]), 10.0);
    on.set(false);
    assert_eq!(ui.paint(BAR, 1.0, |q, _, _| q[0].rect[2]), 20.0);
    on.set(false);
    assert_eq!(frame(&mut ui), D::None, "same condition: nothing rebuilt");
}

#[test]
fn fragments_add_no_gap() {
    let mut ui = Ui::new(
        row()
            .gap(10)
            .child(rect().width(5).background(RED))
            .child(show(false, || rect().width(5)))
            .child(rect().width(5).background(BLUE)),
    );
    assert_eq!(rects(&mut ui, 1.0)[1][0], 15.0, "one gap, not two");
}

#[test]
fn each_keeps_identity_and_scopes_across_updates() {
    let items = signal(vec![(1, RED), (2, BLUE), (3, RED)]);
    let builds = counter();
    let mut ui = Ui::new(row().child(each(items, |item| item.0, {
        let builds = builds.clone();
        move |item| {
            builds.set(builds.get() + 1);
            rect().width(10).background(move || item.get().1)
        }
    })));
    frame(&mut ui);
    assert_eq!(builds.get(), 3);
    let ids = {
        let tree = ui.tree();
        let root = tree.root().unwrap();
        let fragment = tree.children(root)[0];
        tree.children(fragment)
    };

    // Reorder and recolor one: no rebuilds, same nodes.
    items.set(vec![(3, RED), (1, BLUE), (2, BLUE)]);
    let r = ui.paint(BAR, 1.0, |q, _, _| q.iter().map(|q| (q.rect[0], q.color)).collect::<Vec<_>>());
    assert_eq!(builds.get(), 3, "kept keys are not rebuilt");
    assert_eq!(r[1], (10.0, [0.0, 0.0, 1.0, 1.0]), "item 1 moved and updated in place");
    {
        let tree = ui.tree();
        let fragment = tree.children(tree.root().unwrap())[0];
        assert_eq!(tree.children(fragment), vec![ids[2], ids[0], ids[1]]);
    }

    // Remove one: its node and scope go away.
    let effects = graph_stats().effects;
    items.set(vec![(3, RED), (2, BLUE)]);
    frame(&mut ui);
    assert!(!ui.tree().contains(ids[0]));
    assert_eq!(graph_stats().effects, effects - 1, "the removed item's effect is disposed");

    // Add one: only it is built.
    items.set(vec![(3, RED), (2, BLUE), (4, RED)]);
    frame(&mut ui);
    assert_eq!(builds.get(), 4);
}

#[test]
fn dropping_ui_disposes_everything() {
    let color = signal(RED);
    let before = graph_stats();
    let ui = Ui::new(move || {
        let derived = memo(move || color.get());
        row().background(derived).child(show(true, rect))
    });
    drop(ui);
    let after = graph_stats();
    assert_eq!((after.memos, after.bindings, after.roots), (before.memos, before.bindings, before.roots));
    color.set(BLUE); // must not touch the freed tree
}

// --- Text (only with SHELLOUS_TEST_FONT) ---------------------------------

fn test_font() -> Option<Font> {
    let path = std::env::var_os("SHELLOUS_TEST_FONT")?;
    Some(Font::from_path(path).expect("SHELLOUS_TEST_FONT is a readable font"))
}

#[test]
fn text_measures_and_emits_glyph_quads() {
    let Some(font) = test_font() else { return };
    let mut ui = Ui::new(row().align(Align::Start).child(text("Hi").font(&font).font_size(14)));
    let (rects, kinds) = ui.paint(BAR, 1.0, |q, _, upload| {
        assert!(upload.is_some(), "new glyphs are uploaded");
        (q.iter().map(|q| q.rect).collect::<Vec<_>>(), q.iter().map(|q| q.kind).collect::<Vec<_>>())
    });
    assert_eq!(kinds, vec![Quad::GLYPH; 2], "two glyph quads");
    assert!(rects.iter().all(|r| r[0].fract() == 0.0 && r[1].fract() == 0.0), "on whole pixels");
}

#[test]
fn text_change_relayouts_color_change_patches() {
    let Some(font) = test_font() else { return };
    let content = signal(String::from("9:59"));
    let color = signal(Rgba::WHITE);
    let mut ui = Ui::new(
        row().child(rect().width(20).background(BLUE)).child(text(content).font(&font).color(color)),
    );
    frame(&mut ui);
    let before = ui.stats();

    color.set(RED);
    let D::Partial(damage) = frame(&mut ui) else { panic!("expected partial damage") };
    assert_eq!((ui.stats().layouts, ui.stats().rebuilds), (before.layouts, before.rebuilds));
    assert!(damage.iter().all(|r| r.x >= 19), "the box at x 0..20 is untouched");

    content.set(String::from("10:00"));
    frame(&mut ui);
    assert_eq!(ui.stats().layouts, before.layouts + 1);
}

#[test]
fn default_font_is_used_when_none_set() {
    let Some(font) = test_font() else { return };
    set_default_font(font);
    let mut ui = Ui::new(row().child(text("x")));
    assert_eq!(ui.paint(BAR, 1.5, |q, _, _| q.iter().filter(|q| q.kind == Quad::GLYPH).count()), 1);
}

#[test]
fn style_constructors_match_tuple_forms() {
    use crate::bind::Convert;
    assert_eq!(Corners::bottom_right(4.0), Corners { bottom_right: 4.0, ..Corners::ZERO });
    assert_eq!(Corners::new(1.0, 2.0, 3.0, 4.0), (1, 2, 3, 4).convert());
    assert_eq!(Insets::new(1.0, 2.0, 3.0, 4.0), (1, 2, 3, 4).convert());
    assert_eq!(Insets::symmetric(5.0, 6.0), (5, 6).convert());
    assert_eq!(Insets::x(8.0), Insets { left: 8.0, right: 8.0, ..Insets::ZERO });
    assert_eq!(pct(50u8), pct(50.0));
    assert_eq!(Rgba::hex(0x11223380).with_alpha(1.0), Rgba::hex(0x112233ff));
}
