//! Layout, painting and damage.

use super::*;

#[test]
fn row_lays_out_children_with_padding_gap_and_spacer() {
    let mut ui = Ui::new(
        row()
            .padding(4)
            .gap(8)
            .background(BLUE)
            .child(rect().width(24).background(RED))
            .child(spacer())
            .child(rect().width(pct(10.0)).background(RED)),
    );
    let r = rects(&mut ui, 1.0);
    assert_eq!(r[0], [0.0, 0.0, 200.0, 32.0], "root fills the surface");
    assert_eq!(r[1], [4.0, 4.0, 24.0, 24.0], "children stretch to the padded height");
    assert_eq!(r[2], [196.0 - 19.0, 4.0, 19.0, 24.0], "10% of the content box, at the end");
}

#[test]
fn padding_takes_tuples() {
    let mut ui = Ui::new(row().padding((10, 2)).child(rect().width(5).background(RED)));
    assert_eq!(rects(&mut ui, 1.0)[0], [10.0, 2.0, 5.0, 28.0]);
}

#[test]
fn quads_scale_and_snap_to_pixels() {
    let mut ui = Ui::new(row().child(rect().size(10.5, 10).background(RED)));
    // 10.5 * 1.5 = 15.75, snapped to 16.
    assert_eq!(rects(&mut ui, 1.5)[0], [0.0, 0.0, 16.0, 15.0]);
}

#[test]
fn first_frame_is_full_then_nothing() {
    let mut ui = Ui::new(row().background(BLUE));
    assert_eq!(frame(&mut ui), D::Full);
    assert_eq!(frame(&mut ui), D::None);
    assert_eq!(ui.stats().rebuilds, 1, "no work without a change");
}

#[test]
fn paint_change_patches_in_place_and_damages_only_that_node() {
    let color = signal(RED);
    let mut ui = Ui::new(
        row().child(rect().width(20).background(BLUE)).child(rect().width(20).background(color)),
    );
    frame(&mut ui);
    let before = ui.stats();

    color.set(BLUE);
    let damage = frame(&mut ui);

    let after = ui.stats();
    assert_eq!(after.layouts, before.layouts, "no layout");
    assert_eq!(after.rebuilds, before.rebuilds, "no display list rebuild");
    assert_eq!(after.patches, before.patches + 1, "patched in place");
    assert_eq!(damage, D::Partial(vec![Rect::new(19, 0, 22, 32)]));
}

#[test]
fn failed_patch_keeps_damage_of_earlier_patches() {
    let x = signal(100.0f32);
    let opacity = signal(1.0f32);
    let mut ui = Ui::new(
        zstack()
            .align(Align::Start)
            .child(rect().size(10, 10).background(RED).translate_x(x))
            .child(rect().size(10, 10).background(BLUE).translate_x(150.0).opacity(opacity)),
    );
    frame(&mut ui);

    // The first node moves (patched in place), then the second fades out
    // entirely: its quad count changes, so the patch falls back to a rebuild.
    batch(|| {
        x.set(20.0);
        opacity.set(0.0);
    });
    let D::Partial(rects) = frame(&mut ui) else { panic!("expected partial damage") };

    let covers = |x0: i32, x1: i32| rects.iter().any(|r| r.x <= x0 && r.x + r.width as i32 >= x1);
    assert!(covers(100, 110), "old box of the moved node: {rects:?}");
    assert!(covers(20, 30), "new box of the moved node: {rects:?}");
    assert!(covers(150, 160), "box of the faded node: {rects:?}");
}

#[test]
fn setting_equal_value_does_nothing() {
    let color = signal(RED);
    let mut ui = Ui::new(row().background(color));
    frame(&mut ui);
    let before = ui.stats();
    color.set(RED);
    assert_eq!(frame(&mut ui), D::None);
    assert_eq!(ui.stats(), before, "not even an invalidation");
}

#[test]
fn layout_change_relayouts_and_moves_siblings() {
    let width = signal(20u32);
    let mut ui = Ui::new(
        row().child(rect().width(width).background(RED)).child(rect().width(20).background(BLUE)),
    );
    frame(&mut ui);
    let layouts = ui.stats().layouts;
    width.set(30);
    let r = rects(&mut ui, 1.0);
    assert_eq!(ui.stats().layouts, layouts + 1);
    assert_eq!(r[1][0], 30.0, "sibling moved");
}

#[test]
fn translate_moves_subtree_by_patching() {
    let dx = signal(0.0f32);
    let mut ui = Ui::new(row().child(
        rect().translate_x(dx).width(20).background(RED).child(rect().size(5, 5).background(BLUE)),
    ));
    frame(&mut ui);
    let before = ui.stats();
    dx.set(10.0);
    let r = rects(&mut ui, 1.0);
    assert_eq!((ui.stats().layouts, ui.stats().rebuilds), (before.layouts, before.rebuilds));
    assert_eq!((r[0][0], r[1][0]), (10.0, 10.0), "child follows parent");
}

#[test]
fn opacity_multiplies_down_the_tree() {
    let mut ui =
        Ui::new(row().opacity(0.5).child(rect().width(10).opacity(0.5).background(Rgba::WHITE)));
    assert_eq!(ui.paint(BAR, 1.0, |q, _, _| q[0].color[3]), 0.25);
}

#[test]
fn change_in_one_subtree_leaves_the_other_alone() {
    let width = signal(10u32);
    let mut ui = Ui::new(
        row()
            .child(row().child(rect().width(width)).child(rect().width(5)).child(rect().width(5)))
            .child(row().child(rect().width(5)).child(rect().width(5)).child(rect().width(5))),
    );
    frame(&mut ui);
    let before = ui.stats();
    width.set(20);
    frame(&mut ui);
    let after = ui.stats();
    // The leaf and its row; the root always fills and is never measured.
    assert_eq!(after.measured - before.measured, 2);
    // Root, left row, its 3 leaves, right row (shifted). Frames are
    // parent-relative, so the right row's leaves are skipped.
    assert_eq!(after.arranged - before.arranged, 6);
}

#[test]
fn zstack_overlays_children() {
    let mut ui = Ui::new(
        zstack()
            .align(Align::Center)
            .child(rect().size(40, 20).background(BLUE))
            .child(rect().size(10, 10).background(RED)),
    );
    let r = rects(&mut ui, 1.0);
    assert_eq!(r[0], [80.0, 6.0, 40.0, 20.0]);
    assert_eq!(r[1], [95.0, 11.0, 10.0, 10.0], "centered on top of the first");
}

#[test]
fn grow_follows_parent_main_axis() {
    let mut ui =
        Ui::new(column().child(rect().height(4).background(RED)).child(spacer().background(BLUE)));
    assert_eq!(rects(&mut ui, 1.0)[1], [0.0, 4.0, 200.0, 28.0], "spacer fills the column's height");
}

#[test]
fn opaque_root_is_detected() {
    assert!(Ui::new(row().background(RED)).is_opaque());
    assert!(!Ui::new(row().background(RED).radius(4)).is_opaque());
    assert!(
        !Ui::new(row().background(RED).radius(Corners::bottom(4.0))).is_opaque(),
        "one round corner"
    );
    assert!(!Ui::new(row().background(Rgba::new(1.0, 0.0, 0.0, 0.5))).is_opaque());
    assert!(!Ui::new(row()).is_opaque());
}

#[test]
fn corner_radii_reach_the_quad_scaled() {
    let mut ui = Ui::new(row().background(RED).radius((1, 2, 3, 4)));
    let data = ui.paint(BAR, 2.0, |q, _, _| q[0].data);
    assert_eq!(
        data,
        [2.0, 4.0, 6.0, 8.0],
        "top-left, top-right, bottom-right, bottom-left, buffer pixels"
    );

    let mut ui = Ui::new(row().background(RED).radius(Corners::top(5.0)));
    assert_eq!(ui.paint(BAR, 1.0, |q, _, _| q[0].data), [5.0, 5.0, 0.0, 0.0]);
}

#[test]
fn fillet_paints_one_corner_piece() {
    let mut ui = Ui::new(zstack().align(Align::Start).child(
        fillet(Corner::TopRight, 10).background(RED).align_self((Align::End, Align::Start)),
    ));
    let q = ui.paint(BAR, 1.5, |q, _, _| q[0]);
    assert_eq!(q.kind, Quad::FILLET);
    assert_eq!(q.data[0], 1.0, "top-right");
    assert_eq!(q.rect, [285.0, 0.0, 15.0, 15.0], "placed by align_self, snapped to buffer pixels");
    assert!(!Ui::new(fillet(Corner::TopLeft, 10).background(RED)).is_opaque());
}

#[test]
fn input_region_covers_painted_and_interactive_nodes() {
    let wide = signal(false);
    let mut ui = Ui::new(
        zstack()
            .align(Align::Start)
            // Painted, with a painted child inside it: one rect.
            .child(
                row()
                    .size(move || if wide.get() { 60 } else { 40 }, 20)
                    .background(RED)
                    .child(rect().size(10, 10).background(BLUE)),
            )
            // Transparent but clickable.
            .child(rect().size(10, 10).align_self((Align::End, Align::Start)).on_click(|| {}))
            // Transparent, no handlers: not part of the region.
            .child(rect().size(30, 30).align_self((Align::Center, Align::End))),
    );
    ui.paint(BAR, 1.0, |_, _, _| ());
    let region = ui.input_region_changed().map(<[Rect]>::to_vec);
    assert_eq!(region, Some(vec![Rect::new(0, 0, 40, 20), Rect::new(190, 0, 10, 10)]));
    assert_eq!(ui.input_region_changed(), None, "unchanged");

    wide.set(true);
    ui.paint(BAR, 1.0, |_, _, _| ());
    assert_eq!(
        ui.input_region_changed().map(|r| r[0]),
        Some(Rect::new(0, 0, 60, 20)),
        "follows layout"
    );

    // A view that paints nothing is click-through, said once.
    let mut empty = Ui::new(zstack());
    empty.paint(BAR, 1.0, |_, _, _| ());
    assert_eq!(empty.input_region_changed(), Some(&[][..]));
    assert_eq!(empty.input_region_changed(), None);
}

#[test]
fn input_region_is_recomputed_only_when_nodes_move_or_start_painting() {
    let color = signal(RED);
    let x = signal(0.0f32);
    let mut ui = Ui::new(row().child(rect().size(10, 10).background(color).translate_x(x)));
    frame(&mut ui);
    let before = ui.stats().input_changes;

    color.set(BLUE);
    frame(&mut ui);
    assert_eq!(ui.stats().input_changes, before, "a color change takes input where it did");

    x.set(30.0);
    frame(&mut ui);
    assert_eq!(ui.stats().input_changes, before + 1, "a move does not");
}

#[test]
fn a_clipping_node_stands_for_its_children_in_the_input_region() {
    let mut ui =
        Ui::new(
            row().child(
                scroll_y(column().children(
                    (0..100).map(|_| rect().size(50, 10).background(RED).on_click(|| {})),
                ))
                .size(50, 32),
            ),
        );
    frame(&mut ui);
    assert_eq!(ui.input_region_changed(), Some(&[Rect::new(0, 0, 50, 32)][..]));
}

#[test]
fn corner_radii_animate_together() {
    let round = signal(false);
    let mut ui = Ui::new(row().background(RED).radius(
        (move || if round.get() { Corners::top(10.0) } else { Corners::ZERO }).animate(LINEAR_100),
    ));
    let t0 = Instant::now();
    assert_eq!(first(&mut ui, t0, 0).data, [0.0; 4]);
    round.set(true);
    first(&mut ui, t0, 0); // starts the animation
    let mid = first(&mut ui, t0, 50).data;
    assert!((mid[0] - 5.0).abs() < 0.5 && mid[0] == mid[1], "top corners halfway: {mid:?}");
    assert_eq!((mid[2], mid[3]), (0.0, 0.0), "bottom corners stay square");
    assert_eq!(first(&mut ui, t0, 150).data, [10.0, 10.0, 0.0, 0.0]);
}
