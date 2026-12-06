use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use shellous_gfx::Quad;
use shellous_reactive::{ReadSignal, Signal, batch, effect, graph_stats, memo, signal};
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
fn failed_patch_keeps_damage_of_earlier_patches() {
    let x = signal(100.0f32);
    let opacity = signal(1.0f32);
    let mut ui = Ui::new(
        zstack()
            .align(Align::Start)
            .child(rect().size(10, 10).background(RED).translate_x(x))
            .child(rect().size(10, 10).background(BLUE).translate_x(150.0).opacity(opacity)),
    );
    frame(&mut ui);

    // The first node moves (patched in place), then the second fades out
    // entirely: its quad count changes, so the patch falls back to a rebuild.
    batch(|| {
        x.set(20.0);
        opacity.set(0.0);
    });
    let D::Partial(rects) = frame(&mut ui) else { panic!("expected partial damage") };

    let covers = |x0: i32, x1: i32| rects.iter().any(|r| r.x <= x0 && r.x + r.width as i32 >= x1);
    assert!(covers(100, 110), "old box of the moved node: {rects:?}");
    assert!(covers(20, 30), "new box of the moved node: {rects:?}");
    assert!(covers(150, 160), "box of the faded node: {rects:?}");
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
    let mut ui =
        Ui::new(row().opacity(0.5).child(rect().width(10).opacity(0.5).background(Rgba::WHITE)));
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
    let mut ui =
        Ui::new(column().child(rect().height(4).background(RED)).child(spacer().background(BLUE)));
    assert_eq!(rects(&mut ui, 1.0)[1], [0.0, 4.0, 200.0, 28.0], "spacer fills the column's height");
}

#[test]
fn opaque_root_is_detected() {
    assert!(Ui::new(row().background(RED)).is_opaque());
    assert!(!Ui::new(row().background(RED).radius(4)).is_opaque());
    assert!(
        !Ui::new(row().background(RED).radius(Corners::bottom(4.0))).is_opaque(),
        "one round corner"
    );
    assert!(!Ui::new(row().background(Rgba::new(1.0, 0.0, 0.0, 0.5))).is_opaque());
    assert!(!Ui::new(row()).is_opaque());
}

#[test]
fn corner_radii_reach_the_quad_scaled() {
    let mut ui = Ui::new(row().background(RED).radius((1, 2, 3, 4)));
    let data = ui.paint(BAR, 2.0, |q, _, _| q[0].data);
    assert_eq!(
        data,
        [2.0, 4.0, 6.0, 8.0],
        "top-left, top-right, bottom-right, bottom-left, buffer pixels"
    );

    let mut ui = Ui::new(row().background(RED).radius(Corners::top(5.0)));
    assert_eq!(ui.paint(BAR, 1.0, |q, _, _| q[0].data), [5.0, 5.0, 0.0, 0.0]);
}

#[test]
fn fillet_paints_one_corner_piece() {
    let mut ui = Ui::new(zstack().align(Align::Start).child(
        fillet(Corner::TopRight, 10).background(RED).align_self((Align::End, Align::Start)),
    ));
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
    assert_eq!(
        ui.input_region_changed().map(|r| r[0]),
        Some(Rect::new(0, 0, 60, 20)),
        "follows layout"
    );

    // A view that paints nothing is click-through, said once.
    let mut empty = Ui::new(zstack());
    empty.paint(BAR, 1.0, |_, _, _| ());
    assert_eq!(empty.input_region_changed(), Some(&[][..]));
    assert_eq!(empty.input_region_changed(), None);
}

#[test]
fn input_region_is_recomputed_only_when_nodes_move_or_start_painting() {
    let color = signal(RED);
    let x = signal(0.0f32);
    let mut ui = Ui::new(row().child(rect().size(10, 10).background(color).translate_x(x)));
    frame(&mut ui);
    let before = ui.stats().input_changes;

    color.set(BLUE);
    frame(&mut ui);
    assert_eq!(ui.stats().input_changes, before, "a color change takes input where it did");

    x.set(30.0);
    frame(&mut ui);
    assert_eq!(ui.stats().input_changes, before + 1, "a move does not");
}

#[test]
fn a_clipping_node_stands_for_its_children_in_the_input_region() {
    let mut ui =
        Ui::new(
            row().child(
                scroll_y(column().children(
                    (0..100).map(|_| rect().size(50, 10).background(RED).on_click(|| {})),
                ))
                .size(50, 32),
            ),
        );
    frame(&mut ui);
    assert_eq!(ui.input_region_changed(), Some(&[Rect::new(0, 0, 50, 32)][..]));
}

#[test]
fn corner_radii_animate_together() {
    let round = signal(false);
    let mut ui = Ui::new(row().background(RED).radius(
        (move || if round.get() { Corners::top(10.0) } else { Corners::ZERO }).animate(LINEAR_100),
    ));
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
        row()
            .on_hover(tag("row"))
            .child(rect().width(20).on_hover(tag("box")))
            .child(rect().width(20)),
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
    let mut ui =
        Ui::new(row().on_click(move || outer.set((outer.get().0 + 1, outer.get().1))).child(
            rect().width(20).on_click(move || inner.set((inner.get().0, inner.get().1 + 1))),
        ));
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

// --- Animation --------------------------------------------------------------

/// A padded panel sized to one child, `inner` px wide and `tall` px high,
/// gliding when its width changes.
fn growing_panel(inner: Signal<u32>) -> Element {
    growing_panel_with_height(inner, signal(10))
}

fn growing_panel_with_height(inner: Signal<u32>, tall: Signal<u32>) -> Element {
    zstack().align(Align::Start).child(
        row()
            .padding(5)
            .background(RED)
            .width(fit().animate(LINEAR_100))
            .child(rect().size(inner, tall).background(BLUE)),
    )
}

#[test]
fn an_animated_fit_width_glides_to_a_new_content_size() {
    let inner = signal(20u32);
    let mut ui = Ui::new(growing_panel(inner));
    let t0 = Instant::now();
    let panel_width = |q: &[Quad]| q[0].rect[2];
    assert_eq!(at(&mut ui, t0, 0, panel_width), 30.0, "the first size shows at once");
    assert!(!ui.is_animating());

    inner.set(60);
    assert_eq!(at(&mut ui, t0, 0, panel_width), 30.0, "the glide starts from the old size");
    assert!(ui.is_animating());
    assert_eq!(at(&mut ui, t0, 0, panel_width), 30.0);
    assert_eq!(at(&mut ui, t0, 50, panel_width), 50.0, "halfway");
    assert_eq!(at(&mut ui, t0, 100, panel_width), 70.0, "the new size");
    assert!(!ui.is_animating());

    // The content keeps its own size the whole time: only the box glides.
    let child_width = at(&mut ui, t0, 100, |q| q[1].rect[2]);
    assert_eq!(child_width, 60.0);
}

#[test]
fn a_fit_glide_step_relays_out_only_the_panel_and_its_ancestors() {
    let inner = signal(20u32);
    let mut ui = Ui::new(growing_panel(inner));
    let t0 = Instant::now();
    at(&mut ui, t0, 0, |_| ());
    inner.set(60);
    at(&mut ui, t0, 0, |_| ());
    at(&mut ui, t0, 0, |_| ());

    let before = ui.stats().measured;
    at(&mut ui, t0, 50, |_| ());
    // The root takes the surface's size and is never measured.
    assert_eq!(ui.stats().measured - before, 1, "only the panel: its child keeps its cache");
}

#[test]
fn only_the_animated_axis_glides() {
    let (inner, tall) = (signal(20u32), signal(10u32));
    let mut ui = Ui::new(growing_panel_with_height(inner, tall));
    let t0 = Instant::now();
    let panel_size = |q: &[Quad]| (q[0].rect[2], q[0].rect[3]);
    at(&mut ui, t0, 0, |_| ());

    batch(|| {
        inner.set(60);
        tall.set(30);
    });
    assert_eq!(
        at(&mut ui, t0, 0, panel_size),
        (30.0, 40.0),
        "the height jumps, the width starts its glide"
    );
    at(&mut ui, t0, 0, |_| ());
    assert_eq!(at(&mut ui, t0, 50, panel_size), (50.0, 40.0));
}

#[test]
fn a_set_width_ignores_content_changes_even_when_animated() {
    let inner = signal(20u32);
    let width = signal(Length::Px(40.0));
    let mut ui = Ui::new(
        zstack().align(Align::Start).child(
            row()
                .width(animated(width, LINEAR_100))
                .background(RED)
                .child(rect().size(inner, 10).background(BLUE)),
        ),
    );
    let t0 = Instant::now();
    at(&mut ui, t0, 0, |_| ());
    inner.set(60);
    at(&mut ui, t0, 0, |_| ());
    assert!(!ui.is_animating(), "a pixel width does not follow its content");

    // Back to `fit()`: the box jumps to the content once, then glides.
    width.set(Length::Fit);
    assert_eq!(at(&mut ui, t0, 0, |q| q[0].rect[2]), 60.0);
    inner.set(80);
    at(&mut ui, t0, 0, |_| ());
    at(&mut ui, t0, 0, |_| ());
    assert_eq!(at(&mut ui, t0, 50, |q| q[0].rect[2]), 70.0);
}

#[test]
fn overflowing_children_stick_out_past_the_start_with_justify_end() {
    let mut ui =
        Ui::new(zstack().align(Align::Start).child(
            row().width(50).justify(Justify::End).child(rect().size(80, 10).background(BLUE)),
        ));
    let quads = ui.paint(BAR, 1.0, |q, _, _| q.to_vec());
    assert_eq!(quads[0].rect[0], -30.0, "its right edge stays on the box's right edge");
}

#[test]
fn enter_starts_each_new_node_at_the_look_and_animates_to_its_own_values() {
    let keys = signal(vec![1u32]);
    let dot =
        |_| rect().size(10, 10).background(RED).opacity(0.8).enter(look().opacity(0.0), LINEAR_100);
    let mut ui = Ui::new(row().child(each(keys, |k| *k, dot)));
    let t0 = Instant::now();
    let alphas = |q: &[Quad]| q.iter().map(|q| q.color[3]).collect::<Vec<_>>();
    assert!(
        at(&mut ui, t0, 0, alphas).is_empty(),
        "starts transparent (drawing nothing), even on the first frame"
    );
    assert_eq!(at(&mut ui, t0, 50, alphas), [0.4], "halfway to its own opacity");
    assert_eq!(at(&mut ui, t0, 100, alphas), [0.8]);
    assert!(!ui.is_animating());

    // A node added later fades in; the one already shown stays put.
    keys.set(vec![1, 2]);
    assert_eq!(at(&mut ui, t0, 100, alphas), [0.8]);
    assert_eq!(at(&mut ui, t0, 150, alphas), [0.8, 0.4]);
}

#[test]
fn enter_animates_every_prop_the_look_names() {
    let mut ui = Ui::new(
        zstack().align(Align::Start).child(
            rect()
                .size(10, 10)
                .background(RED)
                .enter(look().translate_x(20).background(BLUE), LINEAR_100),
        ),
    );
    let t0 = Instant::now();
    let (x, color) = at(&mut ui, t0, 0, |q| (q[0].rect[0], q[0].color));
    assert_eq!((x, color), (20.0, [0.0, 0.0, 1.0, 1.0]), "the first frame shows the look");
    let (x, color) = at(&mut ui, t0, 50, |q| (q[0].rect[0], q[0].color));
    assert_eq!((x, color), (10.0, [0.5, 0.0, 0.5, 1.0]));
    assert_eq!(at(&mut ui, t0, 100, |q| q[0].rect[0]), 0.0);
    assert!(!ui.is_animating());
}

/// A row of two items, `1` (20 px) and `2` (30 px), that fade out when
/// removed; the bool says whether the left one was clicked.
fn leaving_row(keys: Signal<Vec<u32>>, clicked: Rc<Cell<bool>>) -> Element {
    let item = move |k: ReadSignal<u32>| {
        let clicked = clicked.clone();
        let width = if k.get_untracked() == 1 { 20 } else { 30 };
        rect()
            .size(width, 10)
            .background(RED)
            .on_click(move || clicked.set(true))
            .exit(look().opacity(0.0), LINEAR_100)
    };
    zstack().align(Align::Start).child(row().child(each(keys, |k| *k, item)))
}

#[test]
fn exit_keeps_a_removed_node_drawn_in_place_while_it_fades() {
    let keys = signal(vec![1, 2]);
    let mut ui = Ui::new(leaving_row(keys, Rc::default()));
    let t0 = Instant::now();
    let quads =
        |q: &[Quad]| q.iter().map(|q| (q.rect[0], q.rect[2], q.color[3])).collect::<Vec<_>>();
    at(&mut ui, t0, 0, |_| ());

    keys.set(vec![2]);
    assert_eq!(
        at(&mut ui, t0, 0, quads),
        [(0.0, 20.0, 1.0), (0.0, 30.0, 1.0)],
        "the right one takes the room at once; the left one stays drawn where it was"
    );
    assert_eq!(at(&mut ui, t0, 50, quads), [(0.0, 20.0, 0.5), (0.0, 30.0, 1.0)]);
    assert!(ui.is_animating());
    assert_eq!(at(&mut ui, t0, 100, quads), [(0.0, 30.0, 1.0)], "gone once faded");
    assert!(!ui.is_animating());
}

#[test]
fn a_leaving_node_takes_no_input() {
    let keys = signal(vec![1]);
    let clicked = Rc::new(Cell::new(false));
    let mut ui = Ui::new(leaving_row(keys, clicked.clone()));
    let t0 = Instant::now();
    at(&mut ui, t0, 0, |_| ());

    keys.set(vec![]);
    at(&mut ui, t0, 0, |_| ());
    ui.pointer_move(5.0, 5.0);
    assert!(!ui.pointer_button(0x110, true));
    assert!(!clicked.get());
    assert_eq!(ui.input_region_changed(), Some(&[][..]), "nor any of the input region");
}

#[test]
fn removing_the_parent_of_a_leaving_node_removes_it_at_once() {
    let (shown, keys) = (signal(true), signal(vec![1, 2]));
    let mut ui = Ui::new(row().child(show(shown, move || leaving_row(keys, Rc::default()))));
    let t0 = Instant::now();
    at(&mut ui, t0, 0, |_| ());
    keys.set(vec![2]);
    at(&mut ui, t0, 0, |_| ());

    shown.set(false);
    assert!(at(&mut ui, t0, 10, |q| q.is_empty()));
    assert!(!ui.is_animating());
}

#[test]
fn a_keyed_swap_cross_fades_the_old_and_new_value() {
    let value = signal(Some(20u32));
    let view = |w: u32| {
        rect()
            .size(w, 10)
            .background(RED)
            .enter(look().opacity(0.0), LINEAR_100)
            .exit(look().opacity(0.0), LINEAR_100)
    };
    let mut ui = Ui::new(zstack().align(Align::Start).child(row().child(keyed(value, view))));
    let t0 = Instant::now();
    at(&mut ui, t0, 0, |_| ());
    at(&mut ui, t0, 100, |_| ());

    value.set(Some(40));
    at(&mut ui, t0, 100, |_| ());
    let mid =
        at(&mut ui, t0, 150, |q| q.iter().map(|q| (q.rect[2], q.color[3])).collect::<Vec<_>>());
    assert_eq!(mid, [(20.0, 0.5), (40.0, 0.5)], "old fading out under the new fading in");
    assert_eq!(
        at(&mut ui, t0, 200, |q| q.iter().map(|q| (q.rect[2], q.color[3])).collect::<Vec<_>>()),
        [(40.0, 1.0)]
    );
}

#[test]
fn keyed_rebuilds_its_view_for_each_new_value_and_shows_nothing_for_none() {
    let value = signal(Some(10u32));
    let builds = Rc::new(Cell::new(0));
    let counted = builds.clone();
    let view = move |w: u32| {
        counted.set(counted.get() + 1);
        rect().size(w, 10).background(RED)
    };
    let mut ui = Ui::new(row().child(keyed(value, view)));
    let widths =
        |ui: &mut Ui| ui.paint(BAR, 1.0, |q, _, _| q.iter().map(|q| q.rect[2]).collect::<Vec<_>>());
    assert_eq!(widths(&mut ui), [10.0]);

    value.set(Some(20));
    assert_eq!(widths(&mut ui), [20.0]);
    value.set(Some(20));
    assert_eq!(builds.get(), 2, "the same value keeps its view");

    value.set(None);
    assert!(widths(&mut ui).is_empty());
}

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
    let mut ui = Ui::new(row().child(rect().width(10).background(animated(
        move || if shown.get() { RED } else { Rgba::TRANSPARENT },
        LINEAR_100,
    ))));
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
    let mut ui =
        Ui::new(row().child(rect().width(10).background(RED).translate_x(x.animate(LINEAR_100))));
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
            .child(
                rect()
                    .width(animated(move || if wide.get() { 40 } else { 20 }, LINEAR_100))
                    .background(RED),
            )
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
    let mut ui = Ui::new(
        row()
            .align(Align::Start)
            .child(rect().width(animated(width, LINEAR_100)).height(10).background(RED)),
    );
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
    let mut ui = Ui::new(
        row().child(
            rect()
                .width(20)
                .background((move || if hovered.get() { RED } else { BLUE }).spring())
                .on_hover(move |h| hovered.set(h)),
        ),
    );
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
    let r =
        ui.paint(BAR, 1.0, |q, _, _| q.iter().map(|q| (q.rect[0], q.color)).collect::<Vec<_>>());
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
    assert_eq!(
        (after.memos, after.bindings, after.roots),
        (before.memos, before.bindings, before.roots)
    );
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
        row()
            .child(rect().width(20).background(BLUE))
            .child(text(content).font(&font).color(color)),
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

// --- Images ---------------------------------------------------------------

fn solid(width: u32, height: u32) -> Image {
    Image::from_rgba(Size::new(width, height), vec![255; (4 * width * height) as usize]).unwrap()
}

/// The image quads of a frame.
fn image_quads(ui: &mut Ui) -> Vec<Quad> {
    ui.paint(BAR, 1.0, |q, _, _| q.iter().filter(|q| q.image_id().is_some()).copied().collect())
}

#[test]
fn image_takes_its_natural_size_without_one() {
    let img = solid(40, 20);
    let mut ui = Ui::new(row().align(Align::Start).child(image(img.clone())));
    let q = image_quads(&mut ui);
    assert_eq!(q.len(), 1);
    assert_eq!(q[0].rect, [0.0, 0.0, 40.0, 20.0]);
    assert_eq!(q[0].image_id(), Some(img.id()));
    assert_eq!(q[0].border_color, [0.0, 0.0, 1.0, 1.0], "whole image");
}

#[test]
fn cover_crops_the_centre_and_contain_letterboxes() {
    // A 2:1 image in a 1:1 box.
    let img = solid(200, 100);
    let fit = signal(Fit::Cover);
    let mut ui = Ui::new(row().child(image(img).size(20, 20).fit(fit)));
    let q = image_quads(&mut ui)[0];
    assert_eq!(q.rect, [0.0, 0.0, 20.0, 20.0]);
    assert_eq!(q.border_color, [0.25, 0.0, 0.75, 1.0], "middle half of the width");

    fit.set(Fit::Contain);
    let q = image_quads(&mut ui)[0];
    assert_eq!(q.rect, [0.0, 5.0, 20.0, 10.0], "centred, full width");
    assert_eq!(q.border_color, [0.0, 0.0, 1.0, 1.0]);

    fit.set(Fit::Fill);
    let q = image_quads(&mut ui)[0];
    assert_eq!((q.rect, q.border_color), ([0.0, 0.0, 20.0, 20.0], [0.0, 0.0, 1.0, 1.0]));
}

#[test]
fn image_sits_between_background_and_border_with_radius_and_opacity() {
    let mut ui = Ui::new(row().child(
        image(solid(10, 10)).size(10, 10).background(RED).border(2, BLUE).radius(4).opacity(0.5),
    ));
    let quads = ui.paint(BAR, 1.0, |q, _, _| q.to_vec());
    let kinds: Vec<u32> = quads.iter().map(Quad::base_kind).collect();
    assert_eq!(kinds, [Quad::RECT, Quad::IMAGE, Quad::RECT]);
    assert_eq!(quads[0].border_width, 0.0, "background without border");
    assert_eq!(quads[2].color, [0.0; 4], "border without fill");
    assert_eq!(quads[2].border_width, 2.0);
    assert_eq!(quads[1].data, [4.0; 4], "rounded like the box");
    assert_eq!(quads[1].color, [0.5; 4], "faded");
}

#[test]
fn same_size_image_swap_patches_and_other_size_relayouts() {
    let (a, b, c) = (solid(10, 10), solid(10, 10), solid(30, 10));
    let src = signal(Some(a));
    let mut ui = Ui::new(row().align(Align::Start).child(image(src)));
    frame(&mut ui);
    let before = ui.stats();

    src.set(Some(b.clone()));
    let damage = frame(&mut ui);
    let after = ui.stats();
    assert_eq!(after.layouts, before.layouts, "same size: no layout");
    assert_eq!(after.patches, before.patches + 1);
    assert_eq!(damage, D::Partial(vec![Rect::new(0, 0, 11, 11)]), "only the image");
    assert_eq!(image_quads(&mut ui)[0].image_id(), Some(b.id()));

    src.set(Some(c));
    frame(&mut ui);
    assert_eq!(ui.stats().layouts, after.layouts + 1, "new size: measured again");
    assert_eq!(image_quads(&mut ui)[0].rect[2], 30.0);

    src.set(None);
    assert!(image_quads(&mut ui).is_empty(), "no image, nothing drawn");
}

#[test]
fn image_takes_pointer_input_only_with_an_image() {
    let src = signal(None::<Image>);
    let mut ui = Ui::new(zstack().child(image(src).size(10, 10)));
    frame(&mut ui);
    assert_eq!(ui.input_region_changed(), Some(&[][..]));
    src.set(Some(solid(10, 10)));
    frame(&mut ui);
    assert_eq!(ui.input_region_changed(), Some(&[Rect::new(0, 0, 10, 10)][..]));
}

// --- Keys -----------------------------------------------------------------

fn key(keysym: Keysym, state: KeyState) -> KeyEvent {
    KeyEvent { keysym, code: 0, text: None, modifiers: Modifiers::default(), state, repeats: true }
}

/// A key handler that logs `name` and returns `handled`.
fn log_key(
    log: &Rc<RefCell<Vec<&'static str>>>,
    name: &'static str,
    handled: bool,
) -> impl Fn(&KeyEvent) -> bool + use<> {
    let log = Rc::clone(log);
    move |_| {
        log.borrow_mut().push(name);
        handled
    }
}

#[test]
fn keys_reach_children_first_then_later_siblings_then_the_root() {
    let log = Rc::new(RefCell::new(Vec::new()));
    let mut ui = Ui::new(
        row()
            .on_key(log_key(&log, "root", false))
            .child(
                column()
                    .on_key(log_key(&log, "a", false))
                    .child(rect().on_key(log_key(&log, "a1", false))),
            )
            .child(rect().on_key(log_key(&log, "b", false))),
    );
    assert!(!ui.key(&key(Keysym::Escape, KeyState::Pressed)), "nobody handled it");
    assert_eq!(*log.borrow(), ["b", "a1", "a", "root"]);
}

#[test]
fn a_handled_key_goes_no_further() {
    let log = Rc::new(RefCell::new(Vec::new()));
    let mut ui = Ui::new(
        row()
            .on_key(log_key(&log, "root", true))
            .child(rect().on_key(log_key(&log, "child", true))),
    );
    assert!(ui.key(&key(Keysym::Return, KeyState::Pressed)));
    assert_eq!(*log.borrow(), ["child"]);
}

#[test]
fn key_handlers_follow_shown_views_and_write_signals() {
    let open = signal(true);
    let selected = signal(0);
    let mut ui = Ui::new(row().child(show(open, move || {
        rect().on_key(move |key| {
            if key.is_down() && key.keysym == Keysym::l {
                selected.update(|i| *i += 1);
                return true;
            }
            false
        })
    })));
    assert!(ui.key(&key(Keysym::l, KeyState::Pressed)));
    assert!(ui.key(&key(Keysym::l, KeyState::Repeated)));
    assert!(!ui.key(&key(Keysym::l, KeyState::Released)), "releases are passed on");
    assert_eq!(selected.get(), 2);

    open.set(false);
    assert!(!ui.key(&key(Keysym::l, KeyState::Pressed)), "hidden view's handler is gone");
    assert_eq!(selected.get(), 2);
}

// --- Clipping and scrolling ------------------------------------------------

/// Paints frame by frame (60 Hz) until animations have settled; returns
/// the quads.
fn settled(ui: &mut Ui, size: Size) -> Vec<Quad> {
    let t = Instant::now();
    for frame in 0..600 {
        let quads =
            ui.paint_at(t + Duration::from_millis(frame * 16), size, 1.0, |q, _, _| q.to_vec());
        if !ui.is_animating() {
            return quads;
        }
    }
    panic!("still animating after 10 s");
}

/// Ten 20 px rows in a 32 px tall vertical scroll area: 168 px of range.
fn list(offset: ScrollHandle, selected: Signal<usize>) -> Scroll {
    scroll_y(column().children((0..10).map(move |i| {
        rect().height(20).background(RED).scroll_into_view(move || selected.get() == i)
    })))
    .height(fill())
    .handle(offset)
}

#[test]
fn clip_cuts_children_and_skips_those_outside() {
    let mut ui = Ui::new(zstack().align(Align::Start).child(
        row().size(50, 32).clip().children((0..3).map(|_| rect().width(40).background(RED))),
    ));
    let quads = ui.paint(BAR, 1.0, |q, _, _| q.to_vec());
    assert_eq!(quads.len(), 2, "the third child is entirely outside: not drawn");
    assert_eq!(quads[0].rect, [0.0, 0.0, 40.0, 32.0]);
    assert_eq!(quads[1].rect, [40.0, 0.0, 40.0, 32.0], "drawn whole...");
    assert_eq!(quads[1].clip, [0.0, 0.0, 50.0, 32.0], "...and cut by the shader");
}

#[test]
fn clipped_out_parts_take_no_input() {
    let mut ui = Ui::new(
        zstack()
            .align(Align::Start)
            .child(row().size(50, 32).clip().child(rect().width(120).on_click(|| {}))),
    );
    frame(&mut ui);
    assert_eq!(ui.input_region_changed(), Some(&[Rect::new(0, 0, 50, 32)][..]));
}

#[test]
fn scroll_moves_the_children_within_range() {
    let offset = ScrollHandle::new();
    let mut ui = Ui::new(list(offset, signal(99)));
    assert_eq!(settled(&mut ui, BAR)[0].rect, [0.0, 0.0, 200.0, 20.0]);

    offset.to_y(10.0);
    let quads = settled(&mut ui, BAR);
    assert_eq!(quads[0].rect[1], -10.0, "children move up by the offset");
    assert_eq!(quads.len(), 3, "only the rows that show are drawn");

    offset.to_y(1000.0);
    let quads = settled(&mut ui, BAR);
    let last = quads.last().unwrap();
    assert_eq!(last.rect[1] + last.rect[3], 32.0, "clamped: the last row ends at the bottom");
}

#[test]
fn a_scroll_box_scrolls_a_dynamic_child() {
    let (offset, on) = (ScrollHandle::new(), signal(false));
    let rows = || column().children((0..10).map(|_| rect().height(20).background(RED)));
    let mut ui = Ui::new(scroll_y(show(on, rows)).height(fill()).handle(offset));
    assert!(settled(&mut ui, BAR).is_empty(), "nothing shown yet");

    on.set(true);
    offset.to_y(1000.0);
    let quads = settled(&mut ui, BAR);
    let last = quads.last().unwrap();
    assert_eq!(last.rect[1] + last.rect[3], 32.0, "scrolled to the end of the shown rows");
}

#[test]
fn a_scroll_area_takes_no_room_on_its_axis() {
    let mut ui = Ui::new(
        zstack().align(Align::Start).child(
            column()
                .background(BLUE)
                .child(rect().size(10, 8))
                .child(scroll_y(column().children((0..10).map(|_| rect().size(10, 20))))),
        ),
    );
    let quads = ui.paint(BAR, 1.0, |q, _, _| q.to_vec());
    assert_eq!(quads[0].rect[3], 8.0, "the long list does not make its parent grow");
}

#[test]
fn wheel_scrolls_by_a_step_and_passes_on_at_the_end() {
    let offset = ScrollHandle::new();
    let outer = counter();
    let seen = Rc::clone(&outer);
    let mut ui = Ui::new(
        column()
            .on_scroll(move |_| {
                seen.set(seen.get() + 1);
                true
            })
            .child(list(offset, signal(99))),
    );
    frame(&mut ui);
    ui.pointer_move(10.0, 10.0);

    assert!(ui.scroll(0.0, 15.0, true, 0));
    let step = 32f32.powf(2.0 / 3.0);
    assert!((ui.scroll_target() - step).abs() < 1e-3, "one notch: {}", ui.scroll_target());
    assert_eq!(outer.get(), 0, "the list took it");

    assert!(ui.scroll(0.0, 1000.0, false, 0));
    assert_eq!(ui.scroll_target(), 168.0, "touchpad pixels, clamped to the range");
    frame(&mut ui);
    assert!(ui.scroll(0.0, 5.0, false, 0), "at the end: the parent's handler gets it");
    assert_eq!(outer.get(), 1);
    assert_eq!(ui.scroll_target(), 168.0);
}

#[test]
fn on_scroll_handlers_run_deepest_first() {
    let log = Rc::new(RefCell::new(Vec::new()));
    let (a, b) = (Rc::clone(&log), Rc::clone(&log));
    let mut ui = Ui::new(
        row()
            .on_scroll(move |_| {
                a.borrow_mut().push("root");
                true
            })
            .child(rect().width(50).on_scroll(move |s| {
                b.borrow_mut().push("child");
                s.dy > 0.0
            })),
    );
    frame(&mut ui);
    ui.pointer_move(10.0, 10.0);
    assert!(ui.scroll(0.0, 1.0, false, 0));
    assert!(ui.scroll(0.0, -1.0, false, 0));
    assert_eq!(*log.borrow(), ["child", "child", "root"]);
}

#[test]
fn a_selected_node_is_scrolled_into_view() {
    let (offset, selected) = (ScrollHandle::new(), signal(0usize));
    let mut ui = Ui::new(list(offset, selected));
    settled(&mut ui, BAR);
    assert_eq!(ui.scroll_target(), 0.0, "the first row already shows");

    selected.set(5);
    settled(&mut ui, BAR);
    assert_eq!(
        ui.scroll_target(),
        5.0 * 20.0 + 20.0 - 32.0,
        "scrolled just enough: row 5 at the bottom"
    );
    let quads = settled(&mut ui, BAR);
    let row5 = quads.iter().find(|q| q.rect[1] > 0.0 && q.rect[1] + q.rect[3] == 32.0);
    assert!(row5.is_some(), "and it is drawn there once the glide ends");

    selected.set(2);
    settled(&mut ui, BAR);
    assert_eq!(ui.scroll_target(), 40.0, "back up: row 2 at the top");
}

#[test]
fn a_fresh_list_starts_at_its_selection_without_passing_the_rows_above() {
    // Rows that were ever near the visible area: what a thumbnail grid
    // would load.
    let seen: Rc<RefCell<Vec<usize>>> = Rc::default();
    let offset = ScrollHandle::new();
    let rows = {
        let seen = Rc::clone(&seen);
        (0..10).map(move |i| {
            let seen = Rc::clone(&seen);
            rect().height(20).background(RED).scroll_into_view(i == 8).on_visible(move |v| {
                if v.near {
                    seen.borrow_mut().push(i)
                }
            })
        })
    };
    let mut ui = Ui::new(scroll_y(column().children(rows)).height(fill()).handle(offset));

    let quads = ui.paint(BAR, 1.0, |q, _, _| q.to_vec());
    assert!(!ui.is_animating(), "no glide on the first frame");
    let row8 = quads.iter().find(|q| q.rect[1] + q.rect[3] == 32.0 && q.rect[1] > 0.0);
    assert!(row8.is_some(), "row 8 drawn at the bottom by the very first frame");
    settled(&mut ui, BAR);
    assert_eq!(ui.scroll_target(), 8.0 * 20.0 + 20.0 - 32.0);

    let mut seen = seen.borrow().clone();
    seen.sort_unstable();
    seen.dedup();
    assert_eq!(seen, [6, 7, 8, 9], "only rows around the selection were ever near");
}

#[test]
fn touchpad_scrolls_follow_the_fingers_and_wheel_notches_glide() {
    let offset = ScrollHandle::new();
    let mut ui = Ui::new(list(offset, signal(99)));
    settled(&mut ui, BAR);
    ui.pointer_move(10.0, 10.0);

    ui.scroll(0.0, 12.0, false, 0);
    let quads = ui.paint(BAR, 1.0, |q, _, _| q.to_vec());
    assert_eq!(quads[0].rect[1], -12.0, "moved by exactly the finger's distance, at once");
    assert!(!ui.is_animating(), "no glide behind the fingers");

    ui.scroll(0.0, 15.0, true, 0);
    ui.paint(BAR, 1.0, |_, _, _| ());
    assert!(ui.is_animating(), "a wheel notch glides");
}

#[test]
fn visibility_has_a_margin_and_hysteresis_and_reports_buffer_pixels() {
    // Rows 20 px tall in a 32 px scroll area: near means within 16 px
    // (half the area) of it; it turns false only past 64 px (twice).
    let offset = ScrollHandle::new();
    let seen: Rc<RefCell<Vec<(usize, Visible)>>> = Rc::default();
    let rows = (0..10).map(|i| {
        let seen = Rc::clone(&seen);
        rect().height(20).on_visible(move |v| seen.borrow_mut().push((i, v)))
    });
    let mut ui = Ui::new(
        scroll_y(column().children(rows.collect::<Vec<_>>())).height(fill()).handle(offset),
    );
    let near = |seen: &Rc<RefCell<Vec<(usize, Visible)>>>| {
        let mut state = [None; 10];
        for (i, v) in seen.borrow().iter() {
            state[*i] = Some(v.near);
        }
        state
    };
    let on_screen = |seen: &Rc<RefCell<Vec<(usize, Visible)>>>| {
        let mut state = [None; 10];
        for (i, v) in seen.borrow().iter() {
            state[*i] = Some(v.on_screen);
        }
        state
    };

    ui.paint(BAR, 2.0, |_, _, _| ());
    assert_eq!(seen.borrow().len(), 10, "everyone hears once after the first frame");
    assert_eq!(seen.borrow()[0].1.size, Size::new(400, 40), "buffer pixels at scale 2");
    // Rows 0, 1 show (0..40 > 32 is partly); row 2 starts 8 px past the
    // edge (within 16): near; row 3 starts 28 px past: not.
    assert_eq!(&near(&seen)[..4], &[Some(true), Some(true), Some(true), Some(false)]);
    // Only rows 0 and 1 overlap the area: row 2 is near but off screen.
    assert_eq!(&on_screen(&seen)[..3], &[Some(true), Some(true), Some(false)]);

    seen.borrow_mut().clear();
    ui.paint(BAR, 2.0, |_, _, _| ());
    assert!(seen.borrow().is_empty(), "nothing changed: nobody is called");

    // At scale 1 every size changes (and is reported); nearness does not.
    ui.paint(BAR, 1.0, |_, _, _| ());
    assert_eq!(
        seen.borrow()[0].1,
        Visible { near: true, on_screen: true, size: Size::new(200, 20) }
    );
    seen.borrow_mut().clear();

    // Scroll 60 px down: row 0 (0..20) ends 40 px above the view: past the
    // entering margin but within the leaving one, so it stays near.
    offset.to_y(60.0);
    settled(&mut ui, BAR);
    let state = near(&seen);
    assert_ne!(state[0], Some(false), "row 0 still near");
    assert_eq!(on_screen(&seen)[0], Some(false), "but no longer on screen");
    assert_eq!(on_screen(&seen)[3], Some(true), "row 3 (60..80) scrolled on screen");
    assert_eq!(state[4], Some(true), "row 4 (80..100) came near");

    // Far down: row 0 is now beyond twice the area and lets go.
    offset.to_y(168.0);
    settled(&mut ui, BAR);
    assert_eq!(near(&seen)[0], Some(false));
}

#[test]
fn every_visibility_handler_is_called_in_the_order_added() {
    let calls: Rc<RefCell<Vec<&str>>> = Rc::default();
    let (a, b) = (Rc::clone(&calls), Rc::clone(&calls));
    let mut ui = Ui::new(
        rect()
            .size(10, 10)
            .on_visible(move |_| a.borrow_mut().push("first"))
            .on_visible(move |_| b.borrow_mut().push("second")),
    );
    ui.paint(BAR, 1.0, |_, _, _| ());
    assert_eq!(*calls.borrow(), ["first", "second"]);
}

#[test]
fn nothing_inside_a_clip_scrolled_out_of_view_is_on_screen() {
    // A 20 px scroller 100 px down a 32 px one: their clips intersect to
    // nothing. Its 200 px child, scrolled up by 80, spans 20..220, across
    // the outer view's bottom edge, yet is drawn nowhere.
    let inner = ScrollHandle::new();
    let seen: Rc<Cell<Option<Visible>>> = Rc::default();
    let s = Rc::clone(&seen);
    let mut ui = Ui::new(
        scroll_y(
            column().child(rect().height(100)).child(
                scroll_y(rect().height(200).on_visible(move |v| s.set(Some(v))))
                    .height(20)
                    .handle(inner),
            ),
        )
        .height(fill()),
    );
    settled(&mut ui, BAR);
    inner.to_y(80.0);
    settled(&mut ui, BAR);
    let v = seen.get().expect("reported");
    assert!(!v.on_screen, "{v:?}");

    // A clip reaching past the surface: only the part on the surface counts.
    let seen: Rc<Cell<Option<Visible>>> = Rc::default();
    let s = Rc::clone(&seen);
    let mut ui = Ui::new(
        column()
            .clip()
            .height(100)
            .child(rect().height(40))
            .child(rect().height(20).on_visible(move |v| s.set(Some(v)))),
    );
    settled(&mut ui, BAR);
    let v = seen.get().expect("reported");
    assert!(v.near && !v.on_screen, "below the 32 px surface: {v:?}");
}

/// Like [`list`], but row `i` is colored with red = `i`, so the scroll
/// offset shown can be read from any visible row.
fn numbered_list(offset: ScrollHandle) -> Scroll {
    scroll_y(column().children(
        (0..10u32).map(|i| rect().height(20).background(Rgba::hex(0x0000_00ff | (i << 24)))),
    ))
    .height(fill())
    .handle(offset)
}

/// The scroll offset the quads show: row `i` is at `20 i - offset`.
fn shown_offset(quads: &[Quad]) -> f32 {
    let q = quads[0];
    20.0 * (q.color[0] * 255.0).round() - q.rect[1]
}

#[test]
fn a_fast_swipe_keeps_scrolling_after_the_fingers_lift() {
    let offset = ScrollHandle::new();
    let mut ui = Ui::new(numbered_list(offset));
    settled(&mut ui, BAR);
    ui.pointer_move(10.0, 10.0);

    // 10 px every 10 ms: 1000 px/s, then the fingers lift.
    for t in [0, 10, 20] {
        ui.scroll(0.0, 10.0, false, t);
    }
    assert_eq!(ui.scroll_target(), 30.0, "1:1 while the fingers move");
    assert!(ui.scroll_end(25), "flung");
    // An 800 ms ease-out starting at 1000 px/s covers 267 px: clamped to
    // the end of the list (168).
    assert_eq!(ui.scroll_target(), 168.0);
    let t = Instant::now();
    ui.paint_at(t, BAR, 1.0, |_, _, _| ());
    let early = ui.paint_at(t + Duration::from_millis(100), BAR, 1.0, |q, _, _| shown_offset(q));
    assert!(ui.is_animating(), "still gliding");
    assert!(early > 30.0 && early < 168.0, "partway: {early}");

    // Touching again goes on from where it is shown, not from the target.
    ui.scroll(0.0, 1.0, false, 200);
    let now = ui.paint_at(t + Duration::from_millis(101), BAR, 1.0, |q, _, _| shown_offset(q));
    assert!((now - (early + 1.0)).abs() < 0.5, "{now} after {early}");
    assert!(!ui.is_animating(), "the fling stopped under the fingers");
}

#[test]
fn fingers_that_rest_before_lifting_do_not_fling() {
    let offset = ScrollHandle::new();
    let mut ui = Ui::new(list(offset, signal(99)));
    settled(&mut ui, BAR);
    ui.pointer_move(10.0, 10.0);
    for t in [0, 10, 20] {
        ui.scroll(0.0, 10.0, false, t);
    }
    assert!(!ui.scroll_end(200), "resting 180 ms: no speed left");
    assert_eq!(ui.scroll_target(), 30.0);
    assert!(!ui.scroll_end(210), "and only once");
}

mod perf;
mod perf_scroll;
