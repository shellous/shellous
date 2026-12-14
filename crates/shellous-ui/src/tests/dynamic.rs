//! Dynamic views: `show`, `either`, `each`, and disposal.

use super::*;

#[test]
fn show_builds_and_disposes_its_scope() {
    let visible = signal(false);
    let inner_effects = counter();
    let mut ui = Ui::new(row().child(show(visible, {
        let inner_effects = inner_effects.clone();
        move || {
            let inner_effects = inner_effects.clone();
            effect(move || inner_effects.set(inner_effects.get() + 1));
            rect().width(10).background(RED)
        }
    })));
    assert_eq!(rects(&mut ui, 1.0).len(), 0);
    let baseline = graph_stats();

    visible.set(true);
    assert_eq!(rects(&mut ui, 1.0).len(), 1);
    assert_eq!(inner_effects.get(), 1);
    assert!(graph_stats().effects > baseline.effects);

    visible.set(false);
    let damage = frame(&mut ui);
    assert_eq!(damage, D::Partial(vec![Rect::new(0, 0, 11, 32)]), "the removed box is damaged");
    let after = graph_stats();
    assert_eq!((after.effects, after.roots), (baseline.effects, baseline.roots), "scope disposed");
}

#[test]
fn either_switches_branches() {
    let on = signal(true);
    let mut ui = Ui::new(row().child(either(
        on,
        || rect().width(10).background(RED),
        || rect().width(20).background(BLUE),
    )));
    assert_eq!(ui.paint(BAR, 1.0, |q, _, _| q[0].rect[2]), 10.0);
    on.set(false);
    assert_eq!(ui.paint(BAR, 1.0, |q, _, _| q[0].rect[2]), 20.0);
    on.set(false);
    assert_eq!(frame(&mut ui), D::None, "same condition: nothing rebuilt");
}

#[test]
fn fragments_add_no_gap() {
    let mut ui = Ui::new(
        row()
            .gap(10)
            .child(rect().width(5).background(RED))
            .child(show(false, || rect().width(5)))
            .child(rect().width(5).background(BLUE)),
    );
    assert_eq!(rects(&mut ui, 1.0)[1][0], 15.0, "one gap, not two");
}

#[test]
fn each_keeps_identity_and_scopes_across_updates() {
    let items = signal(vec![(1, RED), (2, BLUE), (3, RED)]);
    let builds = counter();
    let mut ui = Ui::new(row().child(each(items, |item| item.0, {
        let builds = builds.clone();
        move |item| {
            builds.set(builds.get() + 1);
            rect().width(10).background(move || item.get().1)
        }
    })));
    frame(&mut ui);
    assert_eq!(builds.get(), 3);
    let ids = {
        let tree = ui.tree();
        let root = tree.root().unwrap();
        let fragment = tree.children(root)[0];
        tree.children(fragment)
    };

    // Reorder and recolor one: no rebuilds, same nodes.
    items.set(vec![(3, RED), (1, BLUE), (2, BLUE)]);
    let r =
        ui.paint(BAR, 1.0, |q, _, _| q.iter().map(|q| (q.rect[0], q.color)).collect::<Vec<_>>());
    assert_eq!(builds.get(), 3, "kept keys are not rebuilt");
    assert_eq!(r[1], (10.0, [0.0, 0.0, 1.0, 1.0]), "item 1 moved and updated in place");
    {
        let tree = ui.tree();
        let fragment = tree.children(tree.root().unwrap())[0];
        assert_eq!(tree.children(fragment), vec![ids[2], ids[0], ids[1]]);
    }

    // Remove one: its node and scope go away.
    let effects = graph_stats().effects;
    items.set(vec![(3, RED), (2, BLUE)]);
    frame(&mut ui);
    assert!(!ui.tree().contains(ids[0]));
    assert_eq!(graph_stats().effects, effects - 1, "the removed item's effect is disposed");

    // Add one: only it is built.
    items.set(vec![(3, RED), (2, BLUE), (4, RED)]);
    frame(&mut ui);
    assert_eq!(builds.get(), 4);
}

#[test]
fn dropping_ui_disposes_everything() {
    let color = signal(RED);
    let before = graph_stats();
    let ui = Ui::new(move || {
        let derived = memo(move || color.get());
        row().background(derived).child(show(true, rect))
    });
    drop(ui);
    let after = graph_stats();
    assert_eq!(
        (after.memos, after.bindings, after.roots),
        (before.memos, before.bindings, before.roots)
    );
    color.set(BLUE); // must not touch the freed tree
}
