//! Measurements for the animation API (M1–M9), printed as a table. Not a
//! pass/fail test: run it on purpose, in release mode:
//!
//! `cargo test -p shellous-ui --release perf_animation_report -- --ignored --nocapture`

use std::hint::black_box;

use super::*;

static FONT: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../shellous/examples/assets/VioletSans-Regular.otf"
));

/// One 60 Hz frame.
const FRAME: Duration = Duration::from_micros(16_667);

// The API under measurement, in one place so the harness reads the same
// before and after a change to it.

/// Glides to each new content width.
fn glide(e: Element) -> Element {
    e.width(fit().animate(motion::SLOW))
}

/// Fades in when built.
fn appear(e: Element) -> Element {
    e.enter(look().opacity(0.0), motion::SLOW)
}

/// Leaves with an animation.
fn leave(e: Element) -> Element {
    e.exit(look().opacity(0.0), motion::FAST)
}

/// The bar's right panel: a title swapped by `keyed`, and a battery gauge.
fn panel(font: &Font, title: Signal<Option<String>>) -> Element {
    let font_title = font.clone();
    let title =
        keyed(title, move |t| leave(appear(text(t).font(&font_title).font_size(12).color(BLUE))));
    let battery = row()
        .gap(6)
        .align(Align::Center)
        .child(
            row()
                .size(22, 12)
                .padding(2)
                .border(1.5, BLUE)
                .child(rect().width(pct(80.0)).background(BLUE)),
        )
        .child(text("80%").font(font).font_size(12).color(BLUE));
    zstack().align(Align::Start).child(
        glide(row().height(32).padding((10, 0)).gap(8).align(Align::Center).background(RED))
            .justify(Justify::End)
            .clip()
            .child(title)
            .child(battery),
    )
}

fn paint_at_time(ui: &mut Ui, now: Instant) -> usize {
    ui.paint_at(now, Size::new(800, 46), 1.0, |q, _, _| q.len())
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

struct Swap {
    /// Nodes measured in a frame in the middle of the glide (M2).
    measured_mid: u64,
    /// Allocations in that frame (M4).
    allocs_mid: usize,
    /// Rebuilds from the change until idle (M6).
    rebuilds: u64,
    /// Most quads in one frame (M7).
    peak_quads: usize,
    /// Frames drawn after the change before idle (M9).
    frames: u32,
}

/// Swaps the title for a longer one and follows the animation to its end.
fn measure_swap(font: &Font) -> Swap {
    let title = signal(Some(String::from("Terminal")));
    let mut ui = Ui::new(panel(font, title));
    let mut now = settle(&mut ui, Instant::now());

    title.set(Some(String::from("Firefox — A much longer page title")));
    let before = ui.stats();
    let (mut measured_mid, mut allocs_mid, mut peak_quads, mut frames) = (0, 0, 0, 0);
    for i in 0..1000 {
        let measured = ui.stats().measured;
        let (quads, allocs) = count_allocs(|| paint_at_time(&mut ui, now));
        if i == 6 {
            (measured_mid, allocs_mid) = (ui.stats().measured - measured, allocs);
        }
        peak_quads = peak_quads.max(quads);
        frames += 1;
        now += FRAME;
        if !ui.is_animating() {
            break;
        }
    }
    Swap {
        measured_mid,
        allocs_mid,
        rebuilds: ui.stats().rebuilds - before.rebuilds,
        peak_quads,
        frames,
    }
}

/// Mean time per frame over 1000 frames spread across one glide (M3).
fn glide_frame_time(font: &Font) -> Duration {
    let title = signal(Some(String::from("Terminal")));
    let mut ui = Ui::new(panel(font, title));
    let mut now = settle(&mut ui, Instant::now());
    // Warm the glyph cache for both titles, then glide between them.
    let (short, long) =
        (String::from("Terminal"), String::from("Firefox — A much longer page title"));
    title.set(Some(long.clone()));
    now = settle(&mut ui, now);
    title.set(Some(short));
    now = settle(&mut ui, now);

    title.set(Some(long));
    let step = Duration::from_micros(350);
    let mut total = Duration::ZERO;
    for _ in 0..1000 {
        let start = Instant::now();
        black_box(paint_at_time(&mut ui, now));
        total += start.elapsed();
        now += step;
    }
    total / 1000
}

/// Allocations building one text element, with and without `appear`, and
/// the difference (M5).
fn build_allocs(font: &Font) -> (usize, usize) {
    let font2 = font.clone();
    let (_, plain) = count_allocs(|| Ui::new(text("x").font(font).color(BLUE)));
    let (_, animated) = count_allocs(|| Ui::new(appear(text("x").font(&font2).color(BLUE))));
    (plain, animated)
}

/// Mean time per frame of a 200-node tree re-laid out every frame, nothing
/// animating (M8).
fn static_tree_frame_time() -> Duration {
    let width = signal(10u32);
    let rows =
        (0..20).map(|_| row().gap(2).children((0..9).map(|_| rect().size(8, 8).background(BLUE))));
    let mut ui = Ui::new(
        column().padding(4).gap(2).child(rect().size(width, 4).background(RED)).children(rows),
    );
    let mut now = Instant::now();
    for _ in 0..10 {
        ui.paint_at(now, Size::new(400, 400), 1.0, |q, _, _| q.len());
        now += FRAME;
    }
    let mut total = Duration::ZERO;
    for i in 0..1000u32 {
        width.set(10 + i % 2);
        let start = Instant::now();
        black_box(ui.paint_at(now, Size::new(400, 400), 1.0, |q, _, _| q.len()));
        total += start.elapsed();
        now += FRAME;
    }
    total / 1000
}

#[test]
#[ignore = "measurement report; run with --release --ignored --nocapture"]
fn perf_animation_report() {
    let font = Font::from_static(FONT).expect("example font");
    let swap = measure_swap(&font);
    // Median of 5 runs for the timings.
    let median = |mut v: Vec<Duration>| {
        v.sort();
        v[v.len() / 2]
    };
    let glide = median((0..5).map(|_| glide_frame_time(&font)).collect());
    let still = median((0..5).map(|_| static_tree_frame_time()).collect());
    let (plain, animated) = build_allocs(&font);

    println!();
    println!("| #  | metric                                   | value |");
    println!("|----|------------------------------------------|-------|");
    println!(
        "| M1 | size_of::<Node>() bytes                  | {} |",
        std::mem::size_of::<crate::tree::Node>()
    );
    println!("| M2 | nodes measured, mid-glide frame          | {} |", swap.measured_mid);
    println!(
        "| M3 | paint time per glide frame (median of 5) | {:.1} µs |",
        glide.as_secs_f64() * 1e6
    );
    println!("| M4 | allocations, mid-glide frame             | {} |", swap.allocs_mid);
    println!(
        "| M5 | allocations to build text: plain / anim  | {plain} / {animated} (+{}) |",
        animated - plain
    );
    println!("| M6 | rebuilds per title swap                  | {} |", swap.rebuilds);
    println!("| M7 | peak quads during swap                   | {} |", swap.peak_quads);
    println!(
        "| M8 | 200-node relayout frame (median of 5)    | {:.1} µs |",
        still.as_secs_f64() * 1e6
    );
    println!("| M9 | frames after swap until idle (60 Hz)     | {} |", swap.frames);
}
