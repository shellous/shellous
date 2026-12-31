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

fn click(ui: &mut Ui, time: u32) -> bool {
    ui.pointer_button(0x110, true, time) & ui.pointer_button(0x110, false, time)
}

/// Paints at `t0 + ms`.
fn at<R>(ui: &mut Ui, t0: Instant, ms: u64, f: impl FnOnce(&[shellous_gfx::Quad]) -> R) -> R {
    ui.paint_at(t0 + Duration::from_millis(ms), BAR, 1.0, |q, _, _| f(q))
}

fn first(ui: &mut Ui, t0: Instant, ms: u64) -> shellous_gfx::Quad {
    at(ui, t0, ms, |q| q[0])
}

const LINEAR_100: Transition = Transition::tween(Duration::from_millis(100), Easing::Linear);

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

mod animation;
mod cost;
mod dynamic;
mod enter_exit;
mod fit_glide;
mod images;
mod input;
mod layout;
mod perf;
mod perf_scroll;
mod scroll;
mod text;
mod visible;
