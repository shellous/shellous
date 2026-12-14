use std::time::Instant;

use shellous_types::Rgba;

use super::*;
use crate::style::Length;
use crate::tree::{NodeId, Tree};

#[test]
fn easings_hit_their_endpoints() {
    for e in [Easing::Linear, Easing::EaseIn, Easing::EaseOut, Easing::EaseInOut, Easing::OutBack] {
        assert!(e.apply(0.0).abs() < 1e-6, "{e:?} at 0");
        assert!((e.apply(1.0) - 1.0).abs() < 1e-6, "{e:?} at 1");
    }
    assert!(Easing::EaseOut.apply(0.5) > 0.5, "ease-out is ahead at the midpoint");
    assert!(Easing::EaseIn.apply(0.5) < 0.5);
    assert!(
        (0..10).map(|i| Easing::OutBack.apply(i as f32 / 10.0)).any(|v| v > 1.0),
        "out-back overshoots"
    );
}

fn node() -> NodeId {
    slotmap::SlotMap::<NodeId, ()>::with_key().insert(())
}

fn noop(_: &mut Tree, _: NodeId, _: Vec4) -> bool {
    false
}

fn running(to: f32, transition: impl Into<Transition>) -> Running {
    Running::new(node(), 0, noop, 0.1, ([0.0; 4], [to, 0.0, 0.0, 0.0]), transition.into())
}

#[test]
fn tween_follows_curve_and_finishes() {
    let t0 = Instant::now();
    let mut r = running(1.0, Transition::tween(Duration::from_millis(100), Easing::Linear));
    assert_eq!(r.step(t0), ([0.0; 4], false), "starts on its first step");
    let (v, done) = r.step(t0 + Duration::from_millis(50));
    assert!((v[0] - 0.5).abs() < 1e-5 && !done);
    let (v, done) = r.step(t0 + Duration::from_millis(100));
    assert_eq!((v[0], done), (1.0, true));
}

#[test]
fn snappy_spring_settles_quickly_without_overshoot() {
    let t0 = Instant::now();
    let mut r = running(100.0, Spring::snappy());
    r.step(t0);
    let mut max = 0.0f32;
    let mut frames = 0;
    loop {
        frames += 1;
        let (v, done) = r.step(t0 + Duration::from_micros(8_333 * frames));
        max = max.max(v[0]);
        if done {
            break;
        }
        assert!(frames < 120, "did not settle within 1 s");
    }
    assert!(max <= 100.5, "overshoot {max}");
    assert!(frames < 60, "took {frames} frames at 120 Hz");
}

#[test]
fn spring_retarget_keeps_velocity() {
    let t0 = Instant::now();
    let mut r = running(100.0, Spring::snappy());
    r.step(t0);
    r.step(t0 + Duration::from_millis(50));
    let moving = r.velocity()[0];
    assert!(moving > 0.0);
    r.retarget([0.0; 4], Spring::snappy().into());
    assert_eq!(r.velocity()[0], moving, "velocity survives retarget");
    r.step(t0 + Duration::from_millis(50));
    let (v, _) = r.step(t0 + Duration::from_millis(58));
    assert!(v[0] > r.from()[0], "still moving forward before turning around");
}

#[test]
fn long_stall_is_capped() {
    let t0 = Instant::now();
    let mut r = running(100.0, Spring::bouncy());
    r.step(t0);
    let (v, _) = r.step(t0 + Duration::from_secs(10));
    assert!(v[0].is_finite() && v[0] < 100.0, "one step covers at most 64 ms");
}

#[test]
fn only_pixel_lengths_interpolate() {
    assert!(Length::Fit.to_vec4().is_none());
    assert_eq!(Length::Px(3.0).to_vec4(), Some([3.0, 0.0, 0.0, 0.0]));
    assert_eq!(Rgba::fade_from(Rgba::WHITE), Some(Rgba::new(1.0, 1.0, 1.0, 0.0)));
}
