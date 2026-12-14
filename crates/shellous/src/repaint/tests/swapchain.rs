//! The harness itself, and swapchain shapes, resizes and scale changes.

use super::harness::*;
use super::*;

#[test]
fn harness_catches_a_repaint_that_ignores_buffer_age() {
    let right = signal(false);
    let config = ChainConfig { policy: Policy::RoundRobin(2), reports_age: true };
    let mut surface = Surface::new(glider(right), Size::new(320, 120), 1.0, config, Instant::now());
    surface.broken = true;
    surface.run(3).unwrap();
    right.set(true);
    let error =
        surface.run(40).expect_err("repainting only this frame's damage leaves stale pixels");
    assert!(error.contains("stale"), "{error}");
}

// ---------------------------------------------------------------------------
// Swapchain shapes.

#[test]
fn buffer_ages_0_through_6_and_short_history() {
    let right = signal(false);
    let results = for_each_chain(
        Size::new(320, 120),
        1.5,
        || glider(right),
        |s| {
            s.run(3)?;
            for _ in 0..4 {
                right.update(|r| *r = !*r);
                s.run(30)?;
            }
            Ok(())
        },
    );
    for (config, stats) in results {
        assert!(stats.presented > 100, "{config:?}: {stats:?}");
        match (&config.policy, config.reports_age) {
            // Ages up to the history length + 1 repaint only what changed.
            (Policy::RoundRobin(n), true) if *n <= DAMAGE_HISTORY + 1 => {
                assert!(stats.partial > stats.presented / 2, "{config:?}: {stats:?}");
            }
            // Age 6: older than the history, always drawn in full.
            (Policy::RoundRobin(_), true) => assert_eq!(stats.partial, 0, "{config:?}: {stats:?}"),
            // Age 0 (unknown): always drawn in full.
            (_, false) => assert_eq!(stats.partial, 0, "{config:?}: {stats:?}"),
            (Policy::Sequence(_), true) => assert!(stats.partial > 0, "{config:?}: {stats:?}"),
        }
    }
}

// ---------------------------------------------------------------------------
// Size and scale changes.

#[test]
fn resizing_during_animations() {
    let right = signal(false);
    for stale_ages in [false, true] {
        for_each_chain(
            Size::new(320, 120),
            1.0,
            || glider(right),
            |s| {
                s.run(2)?;
                right.set(true);
                s.run(5)?;
                // Mid-glide: grow, shrink (the box ends up partly outside),
                // grow back, each with a few frames between.
                for size in [
                    Size::new(400, 160),
                    Size::new(200, 80),
                    Size::new(321, 121),
                    Size::new(320, 120),
                ] {
                    s.set_size(size, stale_ages);
                    s.run(4)?;
                }
                right.set(false);
                s.run(3)?;
                s.set_size(Size::new(360, 100), stale_ages);
                s.run(30)
            },
        );
    }
}

#[test]
fn fractional_scale_changes() {
    let right = signal(false);
    for stale_ages in [false, true] {
        for_each_chain(
            Size::new(320, 120),
            1.0,
            || glider(right),
            |s| {
                s.run(2)?;
                for (i, scale) in [1.25, 1.5, 1.75, 2.0, 1.5, 1.2, 1.0].into_iter().enumerate() {
                    if i % 2 == 0 {
                        right.update(|r| *r = !*r);
                    }
                    s.run(3)?;
                    s.set_scale(scale, stale_ages);
                    s.run(3)?;
                }
                s.run(30)
            },
        );
    }
}
