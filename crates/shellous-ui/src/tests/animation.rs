//! Animated props: tweens, springs, retargeting.

use super::*;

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
