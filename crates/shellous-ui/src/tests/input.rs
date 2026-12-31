//! Pointer and key input.

use shellous_types::CursorShape;

use crate::tree::MouseButton;

use super::*;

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
    assert!(click(&mut ui, 0));
    assert_eq!(clicks.get(), 1);

    // With the badge shown, a click on it goes to the badge, elsewhere to
    // the pill.
    badge.set(true);
    frame(&mut ui);
    ui.pointer_move(2.0, 2.0);
    assert!(click(&mut ui, 1000));
    assert_eq!(clicks.get(), 1);
    ui.pointer_move(20.0, 15.0);
    assert!(click(&mut ui, 2000));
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
    assert!(ui.pointer_button(0x110, true, 0));
    assert_eq!(hits.get(), (0, 0), "nothing on press");
    assert!(ui.pointer_button(0x110, false, 0));
    assert_eq!(hits.get(), (0, 1), "the child took it");

    ui.pointer_move(50.0, 5.0);
    assert!(ui.pointer_button(0x110, true, 0));
    assert!(ui.pointer_button(0x110, false, 0));
    assert_eq!(hits.get(), (1, 1), "outside the child, the row gets it");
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

#[test]
fn cursor_shape_changes() {
    let shape = signal(CursorShape::Pointer);
    let mut ui = Ui::new(row().child(rect().size(20, 20).cursor(shape)));
    frame(&mut ui);
    ui.pointer_move(5.0, 5.0);
    assert_eq!(ui.cursor_changed(), Some(CursorShape::Pointer));
    assert_eq!(ui.cursor_changed(), None);
    shape.set(CursorShape::Grab);
    frame(&mut ui);
    assert_eq!(ui.cursor_changed(), Some(CursorShape::Grab));
    ui.pointer_move(50.0, 5.0);
    assert_eq!(ui.cursor_changed(), Some(CursorShape::Default));
}

// --- Press, drag, release and click --------------------------------------

const LEFT: u32 = 0x110;
const RIGHT: u32 = 0x111;

/// Presses and releases `button` where the pointer is.
fn click_with(ui: &mut Ui, button: u32, time: u32) -> bool {
    ui.pointer_button(button, true, time) & ui.pointer_button(button, false, time)
}

#[test]
fn dragging_off_the_node_cancels_the_click() {
    let clicks = counter();
    let c = clicks.clone();
    let mut ui = Ui::new(row().child(rect().size(20, 20).on_click(move || c.set(c.get() + 1))));
    frame(&mut ui);
    ui.pointer_move(5.0, 5.0);
    assert!(ui.pointer_button(LEFT, true, 0));
    ui.pointer_move(50.0, 5.0);
    assert!(ui.pointer_button(LEFT, false, 0), "the release still belongs to the press");
    assert_eq!(clicks.get(), 0);
}

#[test]
fn releasing_off_the_node_without_a_drag_is_no_click() {
    let clicks = counter();
    let c = clicks.clone();
    let mut ui = Ui::new(row().child(rect().size(2, 2).on_click(move || c.set(c.get() + 1))));
    frame(&mut ui);
    ui.pointer_move(1.0, 1.0);
    assert!(ui.pointer_button(LEFT, true, 0));
    ui.pointer_move(3.5, 1.0); // under the drag threshold, but off the node
    assert!(ui.pointer_button(LEFT, false, 0));
    assert_eq!(clicks.get(), 0);
}

#[test]
fn a_small_wobble_is_still_a_click() {
    let clicks = counter();
    let c = clicks.clone();
    let mut ui = Ui::new(row().child(rect().size(20, 20).on_click(move || c.set(c.get() + 1))));
    frame(&mut ui);
    ui.pointer_move(5.0, 5.0);
    ui.pointer_button(LEFT, true, 0);
    ui.pointer_move(7.0, 6.0); // under the drag threshold
    ui.pointer_button(LEFT, false, 0);
    assert_eq!(clicks.get(), 1);
}

#[test]
fn drag_reports_deltas_outside_the_node_and_does_not_click() {
    let moved = Rc::new(Cell::new((0.0, 0.0)));
    let last = Rc::new(Cell::new((0.0, 0.0)));
    let clicks = counter();
    let (m, l, c) = (moved.clone(), last.clone(), clicks.clone());
    let mut ui = Ui::new(
        row().child(rect().width(10)).child(
            rect()
                .size(20, 20)
                .on_drag(move |e| {
                    m.set((m.get().0 + e.dx, m.get().1 + e.dy));
                    l.set((e.pointer.x, e.pointer.y));
                })
                .on_click(move || c.set(c.get() + 1)),
        ),
    );
    frame(&mut ui);
    ui.pointer_move(15.0, 5.0);
    assert!(ui.pointer_button(LEFT, true, 0));
    ui.pointer_move(16.0, 5.0);
    assert_eq!(moved.get(), (0.0, 0.0), "under the threshold");
    ui.pointer_move(65.0, 8.0); // far outside the node
    assert_eq!(moved.get(), (50.0, 3.0), "the first step covers the threshold too");
    ui.pointer_move(-20.0, 8.0); // even off the surface
    assert_eq!(moved.get(), (-35.0, 3.0));
    assert_eq!(last.get(), (-30.0, 8.0), "node-local");
    assert!(ui.pointer_button(LEFT, false, 10));
    assert_eq!(clicks.get(), 0);

    ui.pointer_move(-30.0, 8.0);
    assert_eq!(moved.get(), (-35.0, 3.0), "released: no more drag");
}

#[test]
fn click_positions_are_node_local() {
    let at = Rc::new(Cell::new((0.0, 0.0)));
    let a = at.clone();
    let mut ui = Ui::new(row().child(rect().width(10)).child(
        rect().size(20, 20).translate_y(4.0).on_button(move |e| {
            a.set((e.pointer.x, e.pointer.y));
            true
        }),
    ));
    frame(&mut ui);
    ui.pointer_move(15.0, 10.0);
    assert!(click(&mut ui, 0));
    assert_eq!(at.get(), (5.0, 6.0), "offset by layout and by translate");
}

#[test]
fn right_click_passes_left_only_handlers_to_the_parent() {
    let got = Rc::new(Cell::new(None));
    let left = counter();
    let (g, l) = (got.clone(), left.clone());
    let mut ui = Ui::new(
        row()
            .on_button(move |e| {
                g.set(Some(e.pointer.button));
                true
            })
            .child(rect().size(20, 20).on_click(move || l.set(l.get() + 1))),
    );
    frame(&mut ui);
    ui.pointer_move(5.0, 5.0);
    assert!(click_with(&mut ui, RIGHT, 0));
    assert_eq!((got.get(), left.get()), (Some(MouseButton::Right), 0));

    got.set(None);
    assert!(click_with(&mut ui, LEFT, 1000));
    assert_eq!((got.get(), left.get()), (None, 1), "the child took the left click");
}

#[test]
fn quick_clicks_in_one_place_count_up() {
    let counts = Rc::new(RefCell::new(Vec::new()));
    let c = counts.clone();
    let mut ui = Ui::new(row().child(rect().size(50, 20).on_button(move |e| {
        c.borrow_mut().push((e.pointer.button, e.count));
        true
    })));
    frame(&mut ui);
    ui.pointer_move(5.0, 5.0);
    click_with(&mut ui, LEFT, 0);
    click_with(&mut ui, LEFT, 200);
    click_with(&mut ui, LEFT, 400);
    click_with(&mut ui, LEFT, 2000); // too late
    click_with(&mut ui, RIGHT, 2100); // another button
    ui.pointer_move(30.0, 5.0); // too far
    click_with(&mut ui, RIGHT, 2200);
    use MouseButton::{Left, Right};
    assert_eq!(
        *counts.borrow(),
        [(Left, 1), (Left, 2), (Left, 3), (Left, 1), (Right, 1), (Right, 1)]
    );
}

#[test]
fn a_press_handler_returning_false_lets_the_parent_take_it() {
    let log = Rc::new(RefCell::new(Vec::new()));
    let (outer, inner) = (log.clone(), log.clone());
    let mut ui = Ui::new(
        row()
            .on_press(move |_| {
                outer.borrow_mut().push("outer");
                true
            })
            .child(rect().size(20, 20).on_press(move |_| {
                inner.borrow_mut().push("inner");
                false
            })),
    );
    frame(&mut ui);
    ui.pointer_move(5.0, 5.0);
    assert!(ui.pointer_button(LEFT, true, 0));
    assert_eq!(*log.borrow(), ["inner", "outer"]);
    assert!(ui.pointer_button(LEFT, false, 0));
}

#[test]
fn nothing_takes_a_press_without_a_pointer_handler() {
    let mut ui = Ui::new(row().on_hover(|_| {}).child(rect().size(20, 20).background(RED)));
    frame(&mut ui);
    ui.pointer_move(5.0, 5.0);
    assert!(!ui.pointer_button(LEFT, true, 0));
    assert!(!ui.pointer_button(LEFT, false, 0));
}

#[test]
fn release_goes_to_the_pressed_node_wherever_the_pointer_is() {
    let released = Rc::new(Cell::new(None));
    let r = released.clone();
    let mut ui = Ui::new(
        row()
            .child(rect().size(20, 20).on_release(move |e| r.set(Some((e.pointer.x, e.pointer.y)))))
            .child(rect().size(20, 20).on_click(|| panic!("not pressed here"))),
    );
    frame(&mut ui);
    ui.pointer_move(5.0, 5.0);
    assert!(ui.pointer_button(LEFT, true, 0));
    ui.pointer_move(30.0, 5.0); // over the sibling
    assert!(ui.pointer_button(LEFT, false, 0));
    assert_eq!(released.get(), Some((30.0, 5.0)));
}

#[test]
fn one_button_at_a_time() {
    let clicks = Rc::new(RefCell::new(Vec::new()));
    let c = clicks.clone();
    let mut ui = Ui::new(row().child(rect().size(20, 20).on_button(move |e| {
        c.borrow_mut().push(e.pointer.button);
        true
    })));
    frame(&mut ui);
    ui.pointer_move(5.0, 5.0);
    assert!(ui.pointer_button(LEFT, true, 0));
    assert!(!ui.pointer_button(RIGHT, true, 0), "ignored while left is held");
    assert!(!ui.pointer_button(RIGHT, false, 0));
    assert!(ui.pointer_button(LEFT, false, 0));
    assert_eq!(*clicks.borrow(), [MouseButton::Left]);
}

#[test]
fn leaving_mid_press_releases() {
    let (released, clicks) = (counter(), counter());
    let (r, c) = (released.clone(), clicks.clone());
    let mut ui = Ui::new(
        row().child(
            rect()
                .size(20, 20)
                .on_release(move |_| r.set(r.get() + 1))
                .on_click(move || c.set(c.get() + 1)),
        ),
    );
    frame(&mut ui);
    ui.pointer_move(5.0, 5.0);
    assert!(ui.pointer_button(LEFT, true, 0));
    ui.pointer_leave(); // the compositor cancelled the grab
    assert_eq!(released.get(), 1);
    assert!(!ui.pointer_button(LEFT, false, 0), "the press is already over");
    assert_eq!((released.get(), clicks.get()), (1, 0));
}

#[test]
fn a_node_removed_mid_drag_drops_the_press() {
    let open = signal(true);
    let drags = counter();
    let d = drags.clone();
    let mut ui = Ui::new(row().child(show(open, move || {
        let d = d.clone();
        rect().size(20, 20).on_drag(move |_| d.set(d.get() + 1))
    })));
    frame(&mut ui);
    ui.pointer_move(5.0, 5.0);
    assert!(ui.pointer_button(LEFT, true, 0));
    open.set(false);
    frame(&mut ui);
    ui.pointer_move(50.0, 5.0);
    assert_eq!(drags.get(), 0);
    assert!(!ui.pointer_button(LEFT, false, 0), "nothing was held any more");
}

#[test]
fn pointer_move_reaches_nodes_under_the_pointer_but_not_during_a_press() {
    let log = Rc::new(RefCell::new(Vec::new()));
    let (outer, inner) = (log.clone(), log.clone());
    let mut ui = Ui::new(
        row()
            .on_pointer_move(move |e| outer.borrow_mut().push(("row", e.x)))
            .child(rect().width(10))
            .child(
                rect()
                    .size(20, 20)
                    .on_pointer_move(move |e| inner.borrow_mut().push(("box", e.x)))
                    .on_drag(|_| {}),
            ),
    );
    frame(&mut ui);
    ui.pointer_move(15.0, 5.0);
    assert_eq!(*log.borrow(), [("box", 5.0), ("row", 15.0)], "deepest first, node-local");

    log.borrow_mut().clear();
    ui.pointer_button(LEFT, true, 0);
    ui.pointer_move(25.0, 5.0);
    assert!(log.borrow().is_empty(), "a held button drags instead");
    ui.pointer_button(LEFT, false, 0);
    ui.pointer_move(5.0, 5.0);
    assert_eq!(*log.borrow(), [("row", 5.0)]);
}

#[test]
fn hover_waits_for_the_release() {
    let hovered = signal(false);
    let mut ui = Ui::new(
        row()
            .child(rect().size(20, 20).on_drag(|_| {}))
            .child(rect().size(20, 20).on_hover(move |h| hovered.set(h))),
    );
    frame(&mut ui);
    ui.pointer_move(5.0, 5.0);
    ui.pointer_button(LEFT, true, 0);
    ui.pointer_move(30.0, 5.0);
    assert!(!hovered.get_untracked(), "dragging over it does not hover it");
    ui.pointer_button(LEFT, false, 0);
    assert!(hovered.get_untracked());
}

#[test]
fn cursor_is_inherited_and_stays_on_the_pressed_node_while_dragging() {
    let mut ui = Ui::new(
        row()
            .child(
                row()
                    .size(20, 20)
                    .cursor(CursorShape::Grab)
                    .child(rect().size(10, 10).on_drag(|_| {})),
            )
            .child(rect().size(20, 20).cursor(CursorShape::Text)),
    );
    frame(&mut ui);
    ui.pointer_move(5.0, 5.0);
    assert_eq!(ui.cursor_changed(), Some(CursorShape::Grab), "from the parent");
    ui.pointer_button(LEFT, true, 0);
    ui.pointer_move(30.0, 5.0); // over the text node
    assert_eq!(ui.cursor_changed(), None, "still the pressed node's");
    ui.pointer_button(LEFT, false, 0);
    assert_eq!(ui.cursor_changed(), Some(CursorShape::Text));
    ui.pointer_leave();
    assert_eq!(ui.cursor_changed(), None, "off the surface the compositor decides");
}
