//! Images.

use super::*;

fn solid(width: u32, height: u32) -> Image {
    Image::from_rgba(Size::new(width, height), vec![255; (4 * width * height) as usize]).unwrap()
}

/// The image quads of a frame.
fn image_quads(ui: &mut Ui) -> Vec<Quad> {
    ui.paint(BAR, 1.0, |q, _, _| q.iter().filter(|q| q.image_id().is_some()).copied().collect())
}

#[test]
fn image_takes_its_natural_size_without_one() {
    let img = solid(40, 20);
    let mut ui = Ui::new(row().align(Align::Start).child(image(img.clone())));
    let q = image_quads(&mut ui);
    assert_eq!(q.len(), 1);
    assert_eq!(q[0].rect, [0.0, 0.0, 40.0, 20.0]);
    assert_eq!(q[0].image_id(), Some(img.id()));
    assert_eq!(q[0].border_color, [0.0, 0.0, 1.0, 1.0], "whole image");
}

#[test]
fn cover_crops_the_centre_and_contain_letterboxes() {
    // A 2:1 image in a 1:1 box.
    let img = solid(200, 100);
    let fit = signal(Fit::Cover);
    let mut ui = Ui::new(row().child(image(img).size(20, 20).fit(fit)));
    let q = image_quads(&mut ui)[0];
    assert_eq!(q.rect, [0.0, 0.0, 20.0, 20.0]);
    assert_eq!(q.border_color, [0.25, 0.0, 0.75, 1.0], "middle half of the width");

    fit.set(Fit::Contain);
    let q = image_quads(&mut ui)[0];
    assert_eq!(q.rect, [0.0, 5.0, 20.0, 10.0], "centred, full width");
    assert_eq!(q.border_color, [0.0, 0.0, 1.0, 1.0]);

    fit.set(Fit::Fill);
    let q = image_quads(&mut ui)[0];
    assert_eq!((q.rect, q.border_color), ([0.0, 0.0, 20.0, 20.0], [0.0, 0.0, 1.0, 1.0]));
}

#[test]
fn image_sits_between_background_and_border_with_radius_and_opacity() {
    let mut ui = Ui::new(row().child(
        image(solid(10, 10)).size(10, 10).background(RED).border(2, BLUE).radius(4).opacity(0.5),
    ));
    let quads = ui.paint(BAR, 1.0, |q, _, _| q.to_vec());
    let kinds: Vec<u32> = quads.iter().map(Quad::base_kind).collect();
    assert_eq!(kinds, [Quad::RECT, Quad::IMAGE, Quad::RECT]);
    assert_eq!(quads[0].border_width, 0.0, "background without border");
    assert_eq!(quads[2].color, [0.0; 4], "border without fill");
    assert_eq!(quads[2].border_width, 2.0);
    assert_eq!(quads[1].data, [4.0; 4], "rounded like the box");
    assert_eq!(quads[1].color, [0.5; 4], "faded");
}

#[test]
fn same_size_image_swap_patches_and_other_size_relayouts() {
    let (a, b, c) = (solid(10, 10), solid(10, 10), solid(30, 10));
    let src = signal(Some(a));
    let mut ui = Ui::new(row().align(Align::Start).child(image(src)));
    frame(&mut ui);
    let before = ui.stats();

    src.set(Some(b.clone()));
    let damage = frame(&mut ui);
    let after = ui.stats();
    assert_eq!(after.layouts, before.layouts, "same size: no layout");
    assert_eq!(after.patches, before.patches + 1);
    assert_eq!(damage, D::Partial(vec![Rect::new(0, 0, 11, 11)]), "only the image");
    assert_eq!(image_quads(&mut ui)[0].image_id(), Some(b.id()));

    src.set(Some(c));
    frame(&mut ui);
    assert_eq!(ui.stats().layouts, after.layouts + 1, "new size: measured again");
    assert_eq!(image_quads(&mut ui)[0].rect[2], 30.0);

    src.set(None);
    assert!(image_quads(&mut ui).is_empty(), "no image, nothing drawn");
}

#[test]
fn image_takes_pointer_input_only_with_an_image() {
    let src = signal(None::<Image>);
    let mut ui = Ui::new(zstack().child(image(src).size(10, 10)));
    frame(&mut ui);
    assert_eq!(ui.input_region_changed(), Some(&[][..]));
    src.set(Some(solid(10, 10)));
    frame(&mut ui);
    assert_eq!(ui.input_region_changed(), Some(&[Rect::new(0, 0, 10, 10)][..]));
}
