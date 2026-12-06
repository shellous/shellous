//! Measurements for scrolling (S1–S9), printed as a table. Not a pass/fail
//! test: run it on purpose, in release mode:
//!
//! `cargo test -p shellous-ui --release perf_scroll_report -- --ignored --nocapture`

use std::hint::black_box;

use super::*;

/// One 60 Hz frame.
const FRAME: Duration = Duration::from_micros(16_667);
/// The surface: a wallpaper-picker-sized panel.
const SURFACE: Size = Size::new(400, 300);
const ROWS: usize = 100;
const COLUMNS: usize = 4;
/// The middle of the range, so a wheel notch either way moves the list.
const MIDDLE: f32 = 1500.0;

// The API under measurement, in one place so the harness reads the same
// before and after a change to it.

/// A scrolling list of `content`, filling its parent vertically, and a way
/// to jump to an offset.
fn scroll_y_fill(content: Element) -> (impl View, impl Fn(f32)) {
    let handle = ScrollHandle::new();
    let view = scroll_y(content).height(fill()).handle(handle);
    (view, move |to| handle.to_y(to))
}

/// The smallest scroll box, for its cost over a plain box.
fn bare_scroll() -> impl View {
    scroll_y(column()).height(fill())
}

// Fixtures.

/// 100 rows of 4 bordered cells, 32 px tall, each kept in view while
/// selected (like the wallpaper picker).
fn grid(selected: Signal<usize>) -> Element {
    column().gap(4).children((0..ROWS).map(move |r| {
        row().gap(4).children((0..COLUMNS).map(move |c| {
            let i = r * COLUMNS + c;
            rect()
                .size(90, 32)
                .radius(6)
                .background(RED)
                .border(2, BLUE)
                .scroll_into_view(move || selected.get() == i)
        }))
    }))
}

/// One frame as the app draws it: paint, then update the input region.
fn paint_at_time(ui: &mut Ui, now: Instant) -> (usize, u64) {
    let out = ui.paint_at(now, SURFACE, 1.0, |q, d, _| (q.len(), damage_px(d)));
    black_box(ui.input_region_changed());
    out
}

/// Buffer pixels a frame's damage covers (what the GPU repaints).
fn damage_px(d: Damage<'_>) -> u64 {
    match d {
        Damage::None => 0,
        Damage::Partial(r) => r.iter().map(|r| r.width as u64 * r.height as u64).sum(),
        Damage::Full => SURFACE.width as u64 * SURFACE.height as u64,
    }
}

/// Frames until the UI stops animating, starting at `now`; returns the time
/// after the last one.
fn settle(ui: &mut Ui, mut now: Instant) -> Instant {
    for _ in 0..1000 {
        paint_at_time(ui, now);
        now += FRAME;
        if !ui.is_animating() {
            break;
        }
    }
    now
}

/// The grid, settled in the middle of its range, with the pointer over it.
struct Fixture {
    ui: Ui,
    now: Instant,
    selected: Signal<usize>,
    /// Keeps the jump alive (it owns nothing, but is what tests would hold).
    _jump: Box<dyn Fn(f32)>,
}

fn fixture() -> Fixture {
    let selected = signal(usize::MAX);
    let (view, jump) = scroll_y_fill(grid(selected));
    let mut ui = Ui::new(view);
    let mut now = settle(&mut ui, Instant::now());
    jump(MIDDLE);
    now = settle(&mut ui, now);
    ui.pointer_move(200.0, 150.0);
    Fixture { ui, now, selected, _jump: Box::new(jump) }
}

/// What a gesture cost from its input until the UI was idle again.
#[derive(Default)]
struct Gesture {
    frames: u32,
    patches: u64,
    rebuilds: u64,
    /// Frames after which the input region was recomputed.
    input_changes: u64,
    peak_quads: usize,
    damage_px: u64,
    /// Mean paint time per frame.
    frame_time: Duration,
    /// Memo, effect and binding runs, input and frames included.
    runs: u64,
}

/// Paints frame by frame until idle after `input` (which runs first).
fn follow(f: &mut Fixture, input: impl FnOnce(&mut Ui)) -> Gesture {
    let (stats, runs) = (f.ui.stats(), graph_stats().runs);
    input(&mut f.ui);
    let mut g = Gesture::default();
    let mut total = Duration::ZERO;
    for _ in 0..1000 {
        let start = Instant::now();
        let (quads, damage) = paint_at_time(&mut f.ui, f.now);
        total += start.elapsed();
        g.frames += 1;
        g.peak_quads = g.peak_quads.max(quads);
        g.damage_px += damage;
        f.now += FRAME;
        if !f.ui.is_animating() {
            break;
        }
    }
    let after = f.ui.stats();
    g.patches = after.patches - stats.patches;
    g.rebuilds = after.rebuilds - stats.rebuilds;
    g.input_changes = after.input_changes - stats.input_changes;
    g.frame_time = total / g.frames;
    g.runs = graph_stats().runs - runs;
    g
}

/// S2: reactive nodes a scroll box adds over a plain box.
fn graph_cost() -> (i64, i64, i64) {
    let count = |build: &dyn Fn() -> Ui| {
        let before = graph_stats();
        let ui = build();
        let after = graph_stats();
        drop(ui);
        (
            after.signals as i64 - before.signals as i64,
            after.bindings as i64 - before.bindings as i64,
            after.effects as i64 - before.effects as i64,
        )
    };
    let scroll = count(&|| Ui::new(bare_scroll()));
    let plain = count(&|| Ui::new(column().height(fill()).child(column())));
    (scroll.0 - plain.0, scroll.1 - plain.1, scroll.2 - plain.2)
}

/// S3: allocations building the grid.
fn build_allocs() -> usize {
    let selected = signal(usize::MAX);
    let (ui, allocs) = count_allocs(|| {
        let (view, jump) = scroll_y_fill(grid(selected));
        (Ui::new(view), jump)
    });
    drop(ui);
    allocs
}

/// Per input event, input only (no paint): runs, allocations, time.
fn per_event(wheel: bool) -> (f64, f64, Duration) {
    const N: u32 = 200;
    let mut f = fixture();
    let runs = graph_stats().runs;
    let mut allocs = 0;
    let start = Instant::now();
    for i in 0..N {
        // Back and forth, so it never reaches an end.
        let dy = if i % 2 == 0 { 15.0 } else { -15.0 };
        let (_, a) = count_allocs(|| black_box(f.ui.scroll(0.0, dy, wheel, i * 10)));
        allocs += a;
    }
    let elapsed = start.elapsed();
    let runs = graph_stats().runs - runs;
    (runs as f64 / N as f64, allocs as f64 / N as f64, elapsed / N)
}

/// S5: one finger frame (a touchpad step then a paint): runs, allocs, time.
fn finger_frame() -> (f64, f64, Duration) {
    const N: u32 = 200;
    let mut f = fixture();
    let runs = graph_stats().runs;
    let (mut allocs, mut total) = (0, Duration::ZERO);
    for i in 0..N {
        let dy = if (i / 20) % 2 == 0 { 6.0 } else { -6.0 };
        let start = Instant::now();
        let (_, a) = count_allocs(|| {
            f.ui.scroll(0.0, dy, false, i * 8);
            black_box(paint_at_time(&mut f.ui, f.now));
        });
        total += start.elapsed();
        allocs += a;
        f.now += FRAME;
    }
    let runs = graph_stats().runs - runs;
    (runs as f64 / N as f64, allocs as f64 / N as f64, total / N)
}

/// S6: one wheel notch, followed to rest.
fn wheel_notch() -> Gesture {
    let mut f = fixture();
    follow(&mut f, |ui| {
        ui.scroll(0.0, 15.0, true, 0);
    })
}

/// S7: a fast swipe, then the fingers lift: followed to rest.
fn fling() -> Gesture {
    let mut f = fixture();
    for t in [0, 10, 20] {
        f.ui.scroll(0.0, 10.0, false, t);
    }
    follow(&mut f, |ui| {
        ui.scroll_end(25);
    })
}

/// S8: the selection moves to a row out of view, which scrolls to it.
fn reveal() -> Gesture {
    let mut f = fixture();
    let selected = f.selected;
    follow(&mut f, |_| selected.set(COLUMNS * 80))
}

/// S9: settled, nothing changes, 100 frames.
fn idle() -> (u64, u64, u64, usize) {
    let mut f = fixture();
    let before = f.ui.stats();
    let (_, allocs) = count_allocs(|| {
        for _ in 0..100 {
            black_box(paint_at_time(&mut f.ui, f.now));
            f.now += FRAME;
        }
    });
    let after = f.ui.stats();
    (
        after.invalidations - before.invalidations,
        after.patches - before.patches,
        after.rebuilds - before.rebuilds,
        allocs,
    )
}

#[test]
#[ignore = "measurement report; run with --release --ignored --nocapture"]
fn perf_scroll_report() {
    let median = |mut v: Vec<Duration>| {
        v.sort();
        v[v.len() / 2]
    };
    let us = |d: Duration| d.as_secs_f64() * 1e6;
    let (signals, bindings, effects) = graph_cost();
    let build = build_allocs();
    let wheel = per_event(true);
    let wheel_ns = median((0..5).map(|_| per_event(true).2).collect());
    let finger = per_event(false);
    let finger_ns = median((0..5).map(|_| per_event(false).2).collect());
    let frame = finger_frame();
    let frame_ns = median((0..5).map(|_| finger_frame().2).collect());
    let notch = wheel_notch();
    let fling = fling();
    let fling_ns = median((0..5).map(|_| self::fling().frame_time).collect());
    let reveal = reveal();
    let idle = idle();

    println!();
    println!("| #   | metric                                          | value |");
    println!("|-----|-------------------------------------------------|-------|");
    println!(
        "| S1  | size_of Node / Content / Paint (bytes)          | {} / {} / {} |",
        std::mem::size_of::<crate::tree::Node>(),
        std::mem::size_of::<crate::tree::Content>(),
        std::mem::size_of::<crate::tree::Paint>(),
    );
    println!(
        "| S2  | scroll box over plain: signals/bindings/effects | {signals} / {bindings} / {effects} |"
    );
    println!("| S3  | allocations to build the 400-cell grid          | {build} |");
    println!(
        "| S4  | wheel event: runs / allocs / time (median of 5) | {:.2} / {:.2} / {:.2} µs |",
        wheel.0,
        wheel.1,
        us(wheel_ns)
    );
    println!(
        "| S4b | finger event: runs / allocs / time              | {:.2} / {:.2} / {:.2} µs |",
        finger.0,
        finger.1,
        us(finger_ns)
    );
    println!(
        "| S5  | finger frame: runs / allocs / time              | {:.2} / {:.2} / {:.2} µs |",
        frame.0,
        frame.1,
        us(frame_ns)
    );
    println!(
        "| S6  | wheel notch: frames/patches/rebuilds/input/quads/dmg | {} / {} / {} / {} / {} / {} px |",
        notch.frames,
        notch.patches,
        notch.rebuilds,
        notch.input_changes,
        notch.peak_quads,
        notch.damage_px
    );
    println!(
        "| S7  | fling: frames/rebuilds/input/dmg, frame time    | {} / {} / {} / {} px, {:.2} µs |",
        fling.frames,
        fling.rebuilds,
        fling.input_changes,
        fling.damage_px,
        us(fling_ns)
    );
    println!(
        "| S8  | reveal: runs / frames / rebuilds                | {} / {} / {} |",
        reveal.runs, reveal.frames, reveal.rebuilds
    );
    println!(
        "| S9  | idle 100 frames: wakes/patches/rebuilds/allocs  | {} / {} / {} / {} |",
        idle.0, idle.1, idle.2, idle.3
    );
}
