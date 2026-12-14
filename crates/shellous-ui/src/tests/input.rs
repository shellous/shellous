//! Pointer and key input.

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
    assert!(ui.pointer_button(0x110, true));
    assert_eq!(clicks.get(), 1);

    // With the badge shown, a click on it goes to the badge, elsewhere to
    // the pill.
    badge.set(true);
    frame(&mut ui);
    ui.pointer_move(2.0, 2.0);
    assert!(ui.pointer_button(0x110, true));
    assert_eq!(clicks.get(), 1);
    ui.pointer_move(20.0, 15.0);
    assert!(ui.pointer_button(0x110, true));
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
    assert!(ui.pointer_button(0x110, true));
    assert!(!ui.pointer_button(0x110, false), "release is not a click");
    ui.pointer_move(50.0, 5.0);
    assert!(ui.pointer_button(0x110, true));
    assert_eq!(hits.get(), (1, 1));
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
