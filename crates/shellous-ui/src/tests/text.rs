//! Text (only with SHELLOUS_TEST_FONT).

use super::*;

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
    assert_eq!(kinds, vec![Quad::GLYPH; 2], "two glyph quads");
    assert!(rects.iter().all(|r| r[0].fract() == 0.0 && r[1].fract() == 0.0), "on whole pixels");
}

#[test]
fn text_change_relayouts_color_change_patches() {
    let Some(font) = test_font() else { return };
    let content = signal(String::from("9:59"));
    let color = signal(Rgba::WHITE);
    let mut ui = Ui::new(
        row()
            .child(rect().width(20).background(BLUE))
            .child(text(content).font(&font).color(color)),
    );
    frame(&mut ui);
    let before = ui.stats();

    color.set(RED);
    let D::Partial(damage) = frame(&mut ui) else { panic!("expected partial damage") };
    assert_eq!((ui.stats().layouts, ui.stats().rebuilds), (before.layouts, before.rebuilds));
    assert!(damage.iter().all(|r| r.x >= 19), "the box at x 0..20 is untouched");

    content.set(String::from("10:00"));
    frame(&mut ui);
    assert_eq!(ui.stats().layouts, before.layouts + 1);
}

#[test]
fn default_font_is_used_when_none_set() {
    let Some(font) = test_font() else { return };
    set_default_font(font);
    let mut ui = Ui::new(row().child(text("x")));
    assert_eq!(ui.paint(BAR, 1.5, |q, _, _| q.iter().filter(|q| q.kind == Quad::GLYPH).count()), 1);
}

#[test]
fn style_constructors_match_tuple_forms() {
    use crate::bind::Convert;
    assert_eq!(Corners::bottom_right(4.0), Corners { bottom_right: 4.0, ..Corners::ZERO });
    assert_eq!(Corners::new(1.0, 2.0, 3.0, 4.0), (1, 2, 3, 4).convert());
    assert_eq!(Insets::new(1.0, 2.0, 3.0, 4.0), (1, 2, 3, 4).convert());
    assert_eq!(Insets::symmetric(5.0, 6.0), (5, 6).convert());
    assert_eq!(Insets::x(8.0), Insets { left: 8.0, right: 8.0, ..Insets::ZERO });
    assert_eq!(pct(50u8), pct(50.0));
    assert_eq!(Rgba::hex(0x11223380).with_alpha(1.0), Rgba::hex(0x112233ff));
}
