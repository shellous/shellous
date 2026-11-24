use std::cell::Cell;
use std::rc::Rc;

use shellous_reactive::signal;
use shellous_types::{Rect, Rgba, Size};

use crate::*;

const RED: Rgba = Rgba::hex(0xff0000ff);
const BLUE: Rgba = Rgba::hex(0x0000ffff);
const BAR: Size = Size::new(200, 32);

/// Paints and returns the damage, discarding quads.
fn frame(ui: &mut Ui, scale: f64) -> Damage {
    ui.paint(BAR, scale, |_, d, _| d.clone())
}

fn quads(ui: &mut Ui, scale: f64) -> Vec<[f32; 4]> {
    ui.paint(BAR, scale, |q, _, _| q.iter().map(|q| q.rect).collect())
}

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
    let rects = quads(&mut ui, 1.0);
    assert_eq!(rects[0], [0.0, 0.0, 200.0, 32.0], "root fills the surface");
    assert_eq!(rects[1], [4.0, 4.0, 24.0, 24.0], "children stretch to the padded height");
    // 10% of the 192px content box, pushed to the end by the spacer.
    assert_eq!(rects[2], [196.0 - 19.0, 4.0, 19.0, 24.0]);
}

#[test]
fn quads_scale_and_snap_to_pixels() {
    let mut ui = Ui::new(row().child(rect().width(10.5).height(10).background(RED)));
    let rects = quads(&mut ui, 1.5);
    // 10.5 * 1.5 = 15.75 -> snapped to 16.
    assert_eq!(rects[0], [0.0, 0.0, 16.0, 15.0]);
}

#[test]
fn first_frame_is_full_then_nothing() {
    let mut ui = Ui::new(row().background(BLUE));
    assert_eq!(frame(&mut ui, 1.0), Damage::Full);
    assert_eq!(frame(&mut ui, 1.0), Damage::None);
    assert_eq!(ui.stats().paints, 1, "no rebuild without a change");
}

#[test]
fn paint_change_skips_layout_and_damages_only_that_node() {
    let color = signal(RED);
    let mut ui = Ui::new(
        row()
            .child(rect().width(20).background(BLUE))
            .child(rect().width(20).background(color)),
    );
    frame(&mut ui, 1.0);
    let before = ui.stats();

    color.set(BLUE);
    let damage = frame(&mut ui, 1.0);

    let after = ui.stats();
    assert_eq!(after.layouts, before.layouts, "paint change must not relayout");
    assert_eq!(after.paints, before.paints + 1);
    // The second box (x 20..40), grown 1px for anti-aliasing.
    assert_eq!(damage, Damage::Partial(vec![Rect::new(19, 0, 22, 32)]));
}

#[test]
fn setting_equal_value_does_nothing() {
    let color = signal(RED);
    let mut ui = Ui::new(row().background(color));
    frame(&mut ui, 1.0);
    let before = ui.stats();
    color.set(RED);
    assert_eq!(frame(&mut ui, 1.0), Damage::None);
    assert_eq!(ui.stats(), before);
}

#[test]
fn layout_change_relayouts_and_moves_siblings() {
    let width = signal(20u32);
    let mut ui = Ui::new(
        row()
            .child(rect().width(width).background(RED))
            .child(rect().width(20).background(BLUE)),
    );
    frame(&mut ui, 1.0);
    let layouts = ui.stats().layouts;

    width.set(30);
    let rects = quads(&mut ui, 1.0);
    assert_eq!(ui.stats().layouts, layouts + 1);
    assert_eq!(rects[1][0], 30.0, "sibling moved");
}

#[test]
fn translate_moves_subtree_without_layout() {
    let dx = signal(0.0f32);
    let mut ui = Ui::new(
        row().child(rect().translate_x(dx).width(20).background(RED).child(rect().width(5).height(5).background(BLUE))),
    );
    frame(&mut ui, 1.0);
    let layouts = ui.stats().layouts;
    dx.set(10.0);
    let rects = quads(&mut ui, 1.0);
    assert_eq!(ui.stats().layouts, layouts);
    assert_eq!((rects[0][0], rects[1][0]), (10.0, 10.0), "child follows parent");
}

#[test]
fn opacity_multiplies_down_the_tree() {
    let mut ui = Ui::new(row().opacity(0.5).child(rect().width(10).opacity(0.5).background(Rgba::WHITE)));
    let alpha = ui.paint(BAR, 1.0, |q, _, _| q[0].color[3]);
    assert_eq!(alpha, 0.25);
}

#[test]
fn hover_enters_and_leaves_nested_nodes() {
    let log = Rc::new(std::cell::RefCell::new(Vec::new()));
    let tag = |name: &'static str| {
        let log = log.clone();
        move |h: bool| log.borrow_mut().push((name, h))
    };
    let mut ui = Ui::new(
        row().on_hover(tag("row")).child(rect().width(20).on_hover(tag("box"))).child(rect().width(20)),
    );
    frame(&mut ui, 1.0);

    ui.pointer_move(5.0, 5.0); // over the box
    ui.pointer_move(30.0, 5.0); // over the second box: only the row stays hovered
    ui.pointer_leave();
    assert_eq!(
        *log.borrow(),
        vec![("row", true), ("box", true), ("box", false), ("row", false)]
    );
}

#[test]
fn click_goes_to_topmost_handler() {
    let hits = Rc::new(Cell::new((0, 0)));
    let mut ui = Ui::new(
        row()
            .on_click({
                let hits = hits.clone();
                move || hits.set((hits.get().0 + 1, hits.get().1))
            })
            .child(rect().width(20).on_click({
                let hits = hits.clone();
                move || hits.set((hits.get().0, hits.get().1 + 1))
            })),
    );
    frame(&mut ui, 1.0);
    ui.pointer_move(5.0, 5.0);
    assert!(ui.pointer_button(0x110, true));
    assert!(!ui.pointer_button(0x110, false), "release is not a click");
    ui.pointer_move(50.0, 5.0);
    assert!(ui.pointer_button(0x110, true));
    assert_eq!(hits.get(), (1, 1));
}

#[test]
fn hover_signal_drives_background() {
    let hovered = signal(false);
    let mut ui = Ui::new(
        row()
            .on_hover(move |h| hovered.set(h))
            .background(move || if hovered.get() { RED } else { BLUE }),
    );
    let color = |ui: &mut Ui| ui.paint(BAR, 1.0, |q, _, _| q[0].color);
    assert_eq!(color(&mut ui), [0.0, 0.0, 1.0, 1.0]);
    ui.pointer_move(1.0, 1.0);
    assert_eq!(color(&mut ui), [1.0, 0.0, 0.0, 1.0]);
}

#[test]
fn dropping_ui_stops_its_effects() {
    let color = signal(RED);
    let ui = Ui::new(row().background(color));
    drop(ui);
    color.set(BLUE); // the prop effect is gone; must not touch the freed tree
}

#[test]
fn many_nodes_one_change_rebuilds_once() {
    let colors: Vec<_> = (0..500).map(|_| signal(RED)).collect();
    let mut ui = Ui::new(row().children(colors.iter().map(|c| rect().width(2).background(*c))));
    let wide = Size::new(1000, 32);
    ui.paint(wide, 1.0, |_, _, _| ());
    let before = ui.stats();
    assert_eq!(before.quads, 500);
    colors[250].set(BLUE);
    let damage = ui.paint(wide, 1.0, |_, d, _| d.clone());
    assert_eq!(ui.stats().layouts, before.layouts);
    assert_eq!(ui.stats().paints, before.paints + 1);
    // Box 250 spans x 500..502, plus 1px of anti-aliasing each side.
    assert_eq!(damage, Damage::Partial(vec![Rect::new(499, 0, 4, 32)]));
    assert!(ui.tree().quads().len() == 500);
}

#[test]
fn state_created_by_view_fn_is_disposed_with_ui() {
    let outer = signal(0);
    let inner_runs = Rc::new(Cell::new(0));
    let ui = Ui::new({
        let inner_runs = inner_runs.clone();
        move || {
            // Created at build time, inside the ui's owner.
            let derived = shellous_reactive::memo(move || outer.get() * 2);
            shellous_reactive::effect(move || {
                derived.get();
                inner_runs.set(inner_runs.get() + 1);
            });
            row()
        }
    });
    outer.set(1);
    assert_eq!(inner_runs.get(), 2);
    drop(ui);
    outer.set(2);
    assert_eq!(inner_runs.get(), 2, "disposed with the ui");
}

#[test]
fn change_in_one_subtree_leaves_the_other_alone() {
    let width = signal(10u32);
    // Two subtrees of 3 leaves each; only the left one changes.
    let mut ui = Ui::new(
        row()
            .child(row().child(rect().width(width)).child(rect().width(5)).child(rect().width(5)))
            .child(row().child(rect().width(5)).child(rect().width(5)).child(rect().width(5))),
    );
    frame(&mut ui, 1.0);
    let before = ui.stats();

    width.set(20);
    frame(&mut ui, 1.0);
    let after = ui.stats();

    // Re-measured: the leaf and its row. The root always fills the surface
    // and is never measured; the right row keeps its cached size.
    assert_eq!(after.measured - before.measured, 2);
    // Arranged: root, left row, its 3 leaves (one resized, two shifted), and
    // the right row (shifted 10px). Frames are parent-relative, so the right
    // row's leaves did not move and are skipped.
    assert_eq!(after.arranged - before.arranged, 6);
}

#[test]
fn unrelated_sibling_subtree_is_not_rearranged_when_it_does_not_move() {
    let width = signal(10u32);
    // The changing subtree is last, so the first subtree keeps its frame.
    let mut ui = Ui::new(
        row()
            .child(row().width(50).child(rect().width(5)).child(rect().width(5)))
            .child(row().child(rect().width(width))),
    );
    frame(&mut ui, 1.0);
    let before = ui.stats();
    width.set(20);
    frame(&mut ui, 1.0);
    let after = ui.stats();
    // root, the right row, its leaf. The left row and its leaves: untouched.
    assert_eq!(after.arranged - before.arranged, 3);
}

#[test]
fn stack_overlays_children() {
    let mut ui = Ui::new(
        stack()
            .align(Align::Center)
            .child(rect().width(40).height(20).background(BLUE))
            .child(rect().width(10).height(10).background(RED)),
    );
    let rects = quads(&mut ui, 1.0);
    assert_eq!(rects[0], [80.0, 6.0, 40.0, 20.0]);
    assert_eq!(rects[1], [95.0, 11.0, 10.0, 10.0], "centered on top of the first");
}

#[test]
fn grow_follows_parent_main_axis() {
    let mut ui = Ui::new(
        column().child(rect().height(4).background(RED)).child(spacer().background(BLUE)),
    );
    let rects = quads(&mut ui, 1.0);
    assert_eq!(rects[1], [0.0, 4.0, 200.0, 28.0], "spacer fills the column's height");
}

fn test_font() -> Option<Font> {
    let path = std::env::var_os("SHELLOUS_TEST_FONT")?;
    Some(Font::from_path(path).expect("SHELLOUS_TEST_FONT is a readable font"))
}

#[test]
fn text_measures_and_emits_glyph_quads() {
    let Some(font) = test_font() else { return };
    let mut ui = Ui::new(row().align(Align::Start).child(text("Hi").font(&font).font_size(14)));
    let (rects, kinds) = ui.paint(BAR, 1.0, |q, _, upload| {
        assert!(upload.is_some(), "new glyphs are uploaded");
        (q.iter().map(|q| q.rect).collect::<Vec<_>>(), q.iter().map(|q| q.kind).collect::<Vec<_>>())
    });
    assert_eq!(kinds, vec![1.0, 1.0], "two glyph quads");
    assert!(rects.iter().all(|r| r[0].fract() == 0.0 && r[1].fract() == 0.0), "on whole pixels");
}

#[test]
fn text_change_relayouts_color_change_only_repaints() {
    let Some(font) = test_font() else { return };
    let content = signal(String::from("9:59"));
    let color = signal(Rgba::WHITE);
    let mut ui = Ui::new(
        row().child(rect().width(20).background(BLUE)).child(text(content).font(&font).color(color)),
    );
    frame(&mut ui, 1.0);
    let before = ui.stats();

    color.set(RED);
    let damage = frame(&mut ui, 1.0);
    assert_eq!(ui.stats().layouts, before.layouts, "color does not relayout");
    let Damage::Partial(rects) = damage else { panic!("expected partial damage, got {damage:?}") };
    assert!(rects.iter().all(|r| r.x >= 19), "the box at x 0..20 is untouched");

    content.set(String::from("10:00"));
    frame(&mut ui, 1.0);
    assert_eq!(ui.stats().layouts, before.layouts + 1);
}

#[test]
fn default_font_is_used_when_none_set() {
    let Some(font) = test_font() else { return };
    set_default_font(font);
    let mut ui = Ui::new(row().child(text("x")));
    let glyphs = ui.paint(BAR, 1.5, |q, _, _| q.iter().filter(|q| q.kind == 1.0).count());
    assert_eq!(glyphs, 1);
}
