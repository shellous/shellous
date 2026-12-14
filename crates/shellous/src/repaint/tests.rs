//! Regression tests for partial repaint.
//!
//! The GPU is replaced by a CPU stand-in that is exact about *which* pixels
//! a quad can touch, not about their colors: each pixel holds a hash of
//! every quad whose footprint covers it, mixed in draw order (as blending
//! is order dependent). The footprint is the one the shader rasterizes:
//! rects and images grown by 1px for anti-aliasing, glyphs and fillets
//! exact, cut to the quad's clip. A pixel left stale by a repaint region
//! that is too small then differs from a full redraw.
//!
//! A simulated swapchain hands out back buffers whose reported age matches
//! their contents; buffers never presented hold garbage. Every presented
//! frame must equal a full redraw of the same display list, pixel for
//! pixel, for every swapchain shape tried.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::time::{Duration, Instant};

use shellous_gfx::Quad;
use shellous_reactive::{Signal, signal};
use shellous_ui::{
    Animate, Corner, Corners, Damage, Font, Image, Ui, View, column, fillet, look, motion, rect,
    show, text, zstack,
};
use shellous_wayland::{Rect, Rgba, Size};

use super::{DAMAGE_HISTORY, DamageHistory, changed_rect};

mod harness;
mod scenes;
mod swapchain;

// ---------------------------------------------------------------------------
// Pure buffer-age logic.

fn r(x: i32, y: i32, w: u32, h: u32) -> Rect {
    Rect::new(x, y, w, h)
}

const ALL: Rect = Rect::new(0, 0, 100, 100);

/// An age callback that must not be called.
fn no_age() -> Result<u32, ()> {
    panic!("buffer age asked when it does not matter")
}

#[test]
fn region_for_every_age_from_0_to_6() {
    let mut history = DamageHistory::default();
    // Oldest to newest.
    for frame in [r(0, 0, 10, 10), r(50, 0, 10, 10), r(0, 50, 10, 10)] {
        assert!(history.record(Some(frame), ALL, false, false));
    }
    let changed = Some(r(90, 90, 5, 5));
    let region =
        |age: u32| history.region(changed, ALL, false, false, || Ok::<_, ()>(age)).unwrap();

    // 0: contents unknown.
    assert_eq!(region(0), Some(ALL));
    // 1: the buffer holds the last frame.
    assert_eq!(region(1), changed);
    // Each older age adds the next older frame.
    assert_eq!(region(2), Some(r(0, 50, 95, 45)));
    assert_eq!(region(3), Some(r(0, 0, 95, 95)));
    assert_eq!(region(4), Some(r(0, 0, 95, 95)));
    // Older than the three frames known: everything.
    assert_eq!(region(5), Some(ALL));
    assert_eq!(region(6), Some(ALL));
}

#[test]
fn history_too_short_means_full_redraw() {
    // Nothing recorded yet: only age 1 can be trusted.
    let empty = DamageHistory::default();
    let changed = Some(r(1, 1, 2, 2));
    for age in 0..=6 {
        let region = empty.region(changed, ALL, false, false, || Ok::<_, ()>(age)).unwrap();
        assert_eq!(region, if age == 1 { changed } else { Some(ALL) }, "age {age}");
    }

    // The history keeps DAMAGE_HISTORY frames: the oldest usable age is one more.
    let mut full = DamageHistory::default();
    for _ in 0..10 {
        full.record(Some(r(0, 0, 1, 1)), ALL, false, false);
    }
    let max_age = (DAMAGE_HISTORY + 1) as u32;
    let region = |age| full.region(changed, ALL, false, false, || Ok::<_, ()>(age)).unwrap();
    assert_eq!(region(max_age), Some(r(0, 0, 3, 3)));
    assert_eq!(region(max_age + 1), Some(ALL));
}

#[test]
fn frames_that_changed_nothing_stay_in_the_history() {
    let mut history = DamageHistory::default();
    history.record(Some(r(0, 0, 10, 10)), ALL, false, false);
    // An animation frame that moved less than a pixel: presented, nothing drawn.
    assert!(history.record(None, ALL, false, true));
    let region = |age| history.region(None, ALL, false, true, || Ok::<_, ()>(age)).unwrap();
    assert_eq!(region(1), None, "the buffer is current: nothing to draw");
    assert_eq!(region(2), None, "the frame before changed nothing either");
    assert_eq!(region(3), Some(r(0, 0, 10, 10)));
}

#[test]
fn full_frames_and_unpresented_frames() {
    let mut history = DamageHistory::default();
    // `full` (on_draw) never asks the age and counts as everything.
    assert_eq!(history.region(None, ALL, true, false, no_age), Ok(Some(ALL)));
    assert!(history.record(None, ALL, true, false));
    // Nothing changed, nothing animating: not presented, not recorded.
    assert_eq!(history.region(None, ALL, false, false, no_age), Ok(None));
    assert!(!history.record(None, ALL, false, false));
    let region = history.region(Some(r(0, 0, 1, 1)), ALL, false, false, || Ok::<_, ()>(2)).unwrap();
    assert_eq!(region, Some(ALL), "the full frame is still the newest");
}

#[test]
fn damage_to_one_rect() {
    assert_eq!(changed_rect(Damage::None, ALL), None);
    assert_eq!(changed_rect(Damage::Full, ALL), Some(ALL));
    let distant = [r(0, 0, 2, 2), r(90, 95, 10, 5)];
    assert_eq!(changed_rect(Damage::Partial(&distant), ALL), Some(r(0, 0, 100, 100)));
}
