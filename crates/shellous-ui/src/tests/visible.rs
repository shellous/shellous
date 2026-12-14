//! `on_visible` reporting.

use super::*;

#[test]
fn visibility_has_a_margin_and_hysteresis_and_reports_buffer_pixels() {
    // Rows 20 px tall in a 32 px scroll area: near means within 16 px
    // (half the area) of it; it turns false only past 64 px (twice).
    let offset = ScrollHandle::new();
    let seen: Rc<RefCell<Vec<(usize, Visible)>>> = Rc::default();
    let rows = (0..10).map(|i| {
        let seen = Rc::clone(&seen);
        rect().height(20).on_visible(move |v| seen.borrow_mut().push((i, v)))
    });
    let mut ui = Ui::new(
        scroll_y(column().children(rows.collect::<Vec<_>>())).height(fill()).handle(offset),
    );
    let near = |seen: &Rc<RefCell<Vec<(usize, Visible)>>>| {
        let mut state = [None; 10];
        for (i, v) in seen.borrow().iter() {
            state[*i] = Some(v.near);
        }
        state
    };
    let on_screen = |seen: &Rc<RefCell<Vec<(usize, Visible)>>>| {
        let mut state = [None; 10];
        for (i, v) in seen.borrow().iter() {
            state[*i] = Some(v.on_screen);
        }
        state
    };

    ui.paint(BAR, 2.0, |_, _, _| ());
    assert_eq!(seen.borrow().len(), 10, "everyone hears once after the first frame");
    assert_eq!(seen.borrow()[0].1.size, Size::new(400, 40), "buffer pixels at scale 2");
    // Rows 0, 1 show (0..40 > 32 is partly); row 2 starts 8 px past the
    // edge (within 16): near; row 3 starts 28 px past: not.
    assert_eq!(&near(&seen)[..4], &[Some(true), Some(true), Some(true), Some(false)]);
    // Only rows 0 and 1 overlap the area: row 2 is near but off screen.
    assert_eq!(&on_screen(&seen)[..3], &[Some(true), Some(true), Some(false)]);

    seen.borrow_mut().clear();
    ui.paint(BAR, 2.0, |_, _, _| ());
    assert!(seen.borrow().is_empty(), "nothing changed: nobody is called");

    // At scale 1 every size changes (and is reported); nearness does not.
    ui.paint(BAR, 1.0, |_, _, _| ());
    assert_eq!(
        seen.borrow()[0].1,
        Visible { near: true, on_screen: true, size: Size::new(200, 20) }
    );
    seen.borrow_mut().clear();

    // Scroll 60 px down: row 0 (0..20) ends 40 px above the view: past the
    // entering margin but within the leaving one, so it stays near.
    offset.to_y(60.0);
    settled(&mut ui, BAR);
    let state = near(&seen);
    assert_ne!(state[0], Some(false), "row 0 still near");
    assert_eq!(on_screen(&seen)[0], Some(false), "but no longer on screen");
    assert_eq!(on_screen(&seen)[3], Some(true), "row 3 (60..80) scrolled on screen");
    assert_eq!(state[4], Some(true), "row 4 (80..100) came near");

    // Far down: row 0 is now beyond twice the area and lets go.
    offset.to_y(168.0);
    settled(&mut ui, BAR);
    assert_eq!(near(&seen)[0], Some(false));
}

#[test]
fn every_visibility_handler_is_called_in_the_order_added() {
    let calls: Rc<RefCell<Vec<&str>>> = Rc::default();
    let (a, b) = (Rc::clone(&calls), Rc::clone(&calls));
    let mut ui = Ui::new(
        rect()
            .size(10, 10)
            .on_visible(move |_| a.borrow_mut().push("first"))
            .on_visible(move |_| b.borrow_mut().push("second")),
    );
    ui.paint(BAR, 1.0, |_, _, _| ());
    assert_eq!(*calls.borrow(), ["first", "second"]);
}

#[test]
fn nothing_inside_a_clip_scrolled_out_of_view_is_on_screen() {
    // A 20 px scroller 100 px down a 32 px one: their clips intersect to
    // nothing. Its 200 px child, scrolled up by 80, spans 20..220, across
    // the outer view's bottom edge, yet is drawn nowhere.
    let inner = ScrollHandle::new();
    let seen: Rc<Cell<Option<Visible>>> = Rc::default();
    let s = Rc::clone(&seen);
    let mut ui = Ui::new(
        scroll_y(
            column().child(rect().height(100)).child(
                scroll_y(rect().height(200).on_visible(move |v| s.set(Some(v))))
                    .height(20)
                    .handle(inner),
            ),
        )
        .height(fill()),
    );
    settled(&mut ui, BAR);
    inner.to_y(80.0);
    settled(&mut ui, BAR);
    let v = seen.get().expect("reported");
    assert!(!v.on_screen, "{v:?}");

    // A clip reaching past the surface: only the part on the surface counts.
    let seen: Rc<Cell<Option<Visible>>> = Rc::default();
    let s = Rc::clone(&seen);
    let mut ui = Ui::new(
        column()
            .clip()
            .height(100)
            .child(rect().height(40))
            .child(rect().height(20).on_visible(move |v| s.set(Some(v)))),
    );
    settled(&mut ui, BAR);
    let v = seen.get().expect("reported");
    assert!(v.near && !v.on_screen, "below the 32 px surface: {v:?}");
}
