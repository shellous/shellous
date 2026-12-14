//! `Fit` sizes that glide to new content.

use super::*;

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
