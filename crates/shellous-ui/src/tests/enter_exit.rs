//! Enter and exit looks, and keyed cross-fades.

use super::*;

#[test]
fn enter_starts_each_new_node_at_the_look_and_animates_to_its_own_values() {
    let keys = signal(vec![1u32]);
    let dot =
        |_| rect().size(10, 10).background(RED).opacity(0.8).enter(look().opacity(0.0), LINEAR_100);
    let mut ui = Ui::new(row().child(each(keys, |k| *k, dot)));
    let t0 = Instant::now();
    let alphas = |q: &[Quad]| q.iter().map(|q| q.color[3]).collect::<Vec<_>>();
    assert!(
        at(&mut ui, t0, 0, alphas).is_empty(),
        "starts transparent (drawing nothing), even on the first frame"
    );
    assert_eq!(at(&mut ui, t0, 50, alphas), [0.4], "halfway to its own opacity");
    assert_eq!(at(&mut ui, t0, 100, alphas), [0.8]);
    assert!(!ui.is_animating());

    // A node added later fades in; the one already shown stays put.
    keys.set(vec![1, 2]);
    assert_eq!(at(&mut ui, t0, 100, alphas), [0.8]);
    assert_eq!(at(&mut ui, t0, 150, alphas), [0.8, 0.4]);
}

#[test]
fn enter_animates_every_prop_the_look_names() {
    let mut ui = Ui::new(
        zstack().align(Align::Start).child(
            rect()
                .size(10, 10)
                .background(RED)
                .enter(look().translate_x(20).background(BLUE), LINEAR_100),
        ),
    );
    let t0 = Instant::now();
    let (x, color) = at(&mut ui, t0, 0, |q| (q[0].rect[0], q[0].color));
    assert_eq!((x, color), (20.0, [0.0, 0.0, 1.0, 1.0]), "the first frame shows the look");
    let (x, color) = at(&mut ui, t0, 50, |q| (q[0].rect[0], q[0].color));
    assert_eq!((x, color), (10.0, [0.5, 0.0, 0.5, 1.0]));
    assert_eq!(at(&mut ui, t0, 100, |q| q[0].rect[0]), 0.0);
    assert!(!ui.is_animating());
}

/// A row of two items, `1` (20 px) and `2` (30 px), that fade out when
/// removed; the bool says whether the left one was clicked.
fn leaving_row(keys: Signal<Vec<u32>>, clicked: Rc<Cell<bool>>) -> Element {
    let item = move |k: ReadSignal<u32>| {
        let clicked = clicked.clone();
        let width = if k.get_untracked() == 1 { 20 } else { 30 };
        rect()
            .size(width, 10)
            .background(RED)
            .on_click(move || clicked.set(true))
            .exit(look().opacity(0.0), LINEAR_100)
    };
    zstack().align(Align::Start).child(row().child(each(keys, |k| *k, item)))
}

#[test]
fn exit_keeps_a_removed_node_drawn_in_place_while_it_fades() {
    let keys = signal(vec![1, 2]);
    let mut ui = Ui::new(leaving_row(keys, Rc::default()));
    let t0 = Instant::now();
    let quads =
        |q: &[Quad]| q.iter().map(|q| (q.rect[0], q.rect[2], q.color[3])).collect::<Vec<_>>();
    at(&mut ui, t0, 0, |_| ());

    keys.set(vec![2]);
    assert_eq!(
        at(&mut ui, t0, 0, quads),
        [(0.0, 20.0, 1.0), (0.0, 30.0, 1.0)],
        "the right one takes the room at once; the left one stays drawn where it was"
    );
    assert_eq!(at(&mut ui, t0, 50, quads), [(0.0, 20.0, 0.5), (0.0, 30.0, 1.0)]);
    assert!(ui.is_animating());
    assert_eq!(at(&mut ui, t0, 100, quads), [(0.0, 30.0, 1.0)], "gone once faded");
    assert!(!ui.is_animating());
}

#[test]
fn a_leaving_node_takes_no_input() {
    let keys = signal(vec![1]);
    let clicked = Rc::new(Cell::new(false));
    let mut ui = Ui::new(leaving_row(keys, clicked.clone()));
    let t0 = Instant::now();
    at(&mut ui, t0, 0, |_| ());

    keys.set(vec![]);
    at(&mut ui, t0, 0, |_| ());
    ui.pointer_move(5.0, 5.0);
    assert!(!ui.pointer_button(0x110, true, 0));
    assert!(!clicked.get());
    assert_eq!(ui.input_region_changed(), Some(&[][..]), "nor any of the input region");
}

#[test]
fn removing_the_parent_of_a_leaving_node_removes_it_at_once() {
    let (shown, keys) = (signal(true), signal(vec![1, 2]));
    let mut ui = Ui::new(row().child(show(shown, move || leaving_row(keys, Rc::default()))));
    let t0 = Instant::now();
    at(&mut ui, t0, 0, |_| ());
    keys.set(vec![2]);
    at(&mut ui, t0, 0, |_| ());

    shown.set(false);
    assert!(at(&mut ui, t0, 10, |q| q.is_empty()));
    assert!(!ui.is_animating());
}

#[test]
fn a_keyed_swap_cross_fades_the_old_and_new_value() {
    let value = signal(Some(20u32));
    let view = |w: u32| {
        rect()
            .size(w, 10)
            .background(RED)
            .enter(look().opacity(0.0), LINEAR_100)
            .exit(look().opacity(0.0), LINEAR_100)
    };
    let mut ui = Ui::new(zstack().align(Align::Start).child(row().child(keyed(value, view))));
    let t0 = Instant::now();
    at(&mut ui, t0, 0, |_| ());
    at(&mut ui, t0, 100, |_| ());

    value.set(Some(40));
    at(&mut ui, t0, 100, |_| ());
    let mid =
        at(&mut ui, t0, 150, |q| q.iter().map(|q| (q.rect[2], q.color[3])).collect::<Vec<_>>());
    assert_eq!(mid, [(20.0, 0.5), (40.0, 0.5)], "old fading out under the new fading in");
    assert_eq!(
        at(&mut ui, t0, 200, |q| q.iter().map(|q| (q.rect[2], q.color[3])).collect::<Vec<_>>()),
        [(40.0, 1.0)]
    );
}

#[test]
fn keyed_rebuilds_its_view_for_each_new_value_and_shows_nothing_for_none() {
    let value = signal(Some(10u32));
    let builds = Rc::new(Cell::new(0));
    let counted = builds.clone();
    let view = move |w: u32| {
        counted.set(counted.get() + 1);
        rect().size(w, 10).background(RED)
    };
    let mut ui = Ui::new(row().child(keyed(value, view)));
    let widths =
        |ui: &mut Ui| ui.paint(BAR, 1.0, |q, _, _| q.iter().map(|q| q.rect[2]).collect::<Vec<_>>());
    assert_eq!(widths(&mut ui), [10.0]);

    value.set(Some(20));
    assert_eq!(widths(&mut ui), [20.0]);
    value.set(Some(20));
    assert_eq!(builds.get(), 2, "the same value keeps its view");

    value.set(None);
    assert!(widths(&mut ui).is_empty());
}
