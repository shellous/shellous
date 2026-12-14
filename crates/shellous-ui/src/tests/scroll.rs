//! Clipping and scrolling.

use super::*;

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
