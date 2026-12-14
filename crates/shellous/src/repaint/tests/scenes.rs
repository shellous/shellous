//! What views do: transparency, rounded corners, distant damage, images
//! and glyphs shared between surfaces.

use super::harness::*;
use super::*;

#[test]
fn moving_disappearing_and_overlapping_transparent_elements() {
    let (moved, shown, clipped) = (signal(false), signal(true), signal(false));
    let view = move || {
        zstack()
            .size(320, 200)
            .background(hex(0x11111bff))
            .child(
                // Translucent panel under everything.
                rect().size(200, 150).background(hex(0x89b4fa80)),
            )
            .child(
                // Translucent box sliding across the panel and other boxes.
                rect()
                    .size(60, 60)
                    .radius(30)
                    .background(hex(0xf9e2af90))
                    .translate_x(
                        (move || if moved.get() { 220.0 } else { 10.0 }).animate(motion::SLOW),
                    )
                    .opacity((move || if moved.get() { 0.4 } else { 1.0 }).animate(motion::SLOW)),
            )
            .child(
                // Appears and disappears, fading and sliding both ways.
                show(shown, || {
                    rect()
                        .size(80, 50)
                        .background(hex(0xa6e3a1a0))
                        .enter(look().opacity(0.0).translate_y(-30.0), motion::NORMAL)
                        .exit(look().opacity(0.0).translate_x(40.0), motion::NORMAL)
                }),
            )
            .child(
                // Moves partly out of a clipping box.
                rect().size(100, 100).clip().child(
                    rect()
                        .size(70, 70)
                        .background(hex(0xcba6f7c0))
                        .translate_x(
                            (move || if clipped.get() { 70.0 } else { 0.0 })
                                .animate(motion::NORMAL),
                        )
                        .translate_y(
                            (move || if clipped.get() { -40.0 } else { 20.0 })
                                .animate(motion::NORMAL),
                        ),
                ),
            )
    };
    for_each_chain(Size::new(320, 200), 1.25, view, |s| {
        s.run(2)?;
        moved.set(true);
        s.run(6)?;
        shown.set(false); // leaves while the other box still moves
        s.run(6)?;
        clipped.set(true);
        shown.set(true); // back before its exit finished
        s.run(10)?;
        moved.set(false);
        shown.set(false);
        s.run(60)?;
        clipped.set(false);
        s.run(40)
    });
}

// ---------------------------------------------------------------------------
// Shapes with soft edges.

#[test]
fn animated_rounded_corners_borders_and_fillets() {
    let on = signal(false);
    let view = move || {
        column()
            .size(300, 160)
            .background(hex(0x1e1e2eff))
            .child(
                rect()
                    .size(200, 60)
                    .radius(
                        (move || Corners::all(if on.get() { 30.0 } else { 0.0 }))
                            .animate(motion::NORMAL),
                    )
                    .border_width(
                        (move || if on.get() { 6.0 } else { 1.0 }).animate(motion::NORMAL),
                    )
                    .border(
                        (move || if on.get() { 6.0 } else { 1.0 }).animate(motion::NORMAL),
                        move || {
                            if on.get() { hex(0xfab387ff) } else { hex(0x585b70ff) }
                        },
                    )
                    .background(
                        (move || if on.get() { hex(0x313244cc) } else { hex(0x31324400) })
                            .animate(motion::SLOW),
                    ),
            )
            .child(
                // A panel whose concave corner sits next to an animated box.
                rect()
                    .size(120, 40)
                    .background(hex(0x45475aff))
                    .opacity((move || if on.get() { 0.5 } else { 1.0 }).animate(motion::NORMAL))
                    .child(fillet(Corner::TopLeft, 12).background(hex(0x45475aff))),
            )
    };
    for_each_chain(Size::new(300, 160), 1.5, view, |s| {
        s.run(2)?;
        for _ in 0..3 {
            on.update(|o| *o = !*o);
            s.run(25)?;
        }
        Ok(())
    });
}

// ---------------------------------------------------------------------------
// Damage in several places at once.

#[test]
fn multiple_distant_damage_rectangles() {
    // `which` picks the boxes that change color this time.
    let which = signal(0u32);
    let spots = [
        (0, 0),
        (390, 0),
        (0, 290),
        (390, 290),
        (200, 150),
        (100, 50),
        (300, 250),
        (50, 200),
        (250, 20),
        (150, 270),
    ];
    let view = move || {
        zstack().size(400, 300).background(hex(0x000000ff)).children(spots.iter().enumerate().map(
            move |(i, &(x, y))| {
                rect().size(10, 10).translate_x(x as f32).translate_y(y as f32).background(
                    move || {
                        if which.get() >> i & 1 == 1 { hex(0xffffffff) } else { hex(0x333333ff) }
                    },
                )
            },
        ))
    };
    let results = for_each_chain(Size::new(400, 300), 1.0, view, |s| {
        s.run(2)?;
        // Two opposite corners at once, then each corner alone on
        // successive frames (an aged buffer needs both), then all ten
        // boxes (more rects than are kept apart).
        for mask in [0b1001, 0b0001, 0b1000, 0b0010, 0b0100, 0b11_1111_1111, 0, 0b1001] {
            which.set(mask);
            s.run(1)?;
        }
        s.run(5)
    });
    for (config, stats) in results {
        assert!(
            stats.max_rects >= 2,
            "{config:?}: distant changes should be separate rects: {stats:?}"
        );
    }
}

// ---------------------------------------------------------------------------
// Several surfaces sharing an image and the glyph atlas.

#[test]
fn one_image_and_the_glyph_atlas_shared_by_two_surfaces() {
    let mut pixels = Vec::new();
    for i in 0..16 * 16u32 {
        pixels.extend_from_slice(&[
            (i * 7) as u8,
            (i * 13) as u8,
            200,
            if i % 5 == 0 { 128 } else { 255 },
        ]);
    }
    let picture = Image::from_rgba(Size::new(16, 16), pixels).unwrap();
    let font = font();
    let (moved, shown, clock) = (signal(false), signal(true), signal(0u32));

    let first = {
        let (picture, font) = (picture.clone(), font.clone());
        move || {
            zstack()
                .size(300, 120)
                .background(hex(0x1e1e2eff))
                .child(
                    shellous_ui::image(Some(picture.clone())).size(64, 64).radius(10).translate_x(
                        (move || if moved.get() { 200.0 } else { 0.0 }).animate(motion::NORMAL),
                    ),
                )
                .child(text("static label").font(&font).font_size(14.0).translate_y(80.0))
        }
    };
    let second = {
        let (picture, font) = (picture.clone(), font.clone());
        move || {
            zstack()
                .size(200, 100)
                .background(hex(0x181825ff))
                .child(show(shown, {
                    let picture = picture.clone();
                    move || {
                        shellous_ui::image(Some(picture.clone()))
                            .size(100, 50)
                            .exit(look().opacity(0.0), motion::FAST)
                    }
                }))
                .child(
                    // New glyphs every tick: the shared atlas grows while the
                    // first surface draws nothing.
                    text(move || format!("{:02}:{:02}", clock.get() / 60, clock.get() % 60))
                        .font(&font)
                        .font_size(18.0)
                        .translate_y(60.0),
                )
        }
    };

    let now = Instant::now();
    for config in ChainConfig::all() {
        let other = ChainConfig { policy: Policy::RoundRobin(3), reports_age: true };
        let mut a = Surface::new(first(), Size::new(300, 120), 1.5, config.clone(), now);
        let mut b = Some(Surface::new(second(), Size::new(200, 100), 1.0, other, now));
        let step = |a: &mut Surface, b: &mut Option<Surface>| -> Result<(), String> {
            a.frame().map_err(|e| format!("first surface: {e}"))?;
            match b {
                Some(b) => b.frame().map_err(|e| format!("second surface: {e}")),
                None => Ok(()),
            }
        };
        let mut run = || -> Result<(), String> {
            for _ in 0..3 {
                step(&mut a, &mut b)?;
            }
            let idle = a.stats.presented;
            for t in 0..20 {
                clock.set(t * 7);
                step(&mut a, &mut b)?;
            }
            assert_eq!(a.stats.presented, idle, "text on another surface must not redraw this one");
            moved.set(true);
            shown.set(false);
            for _ in 0..20 {
                step(&mut a, &mut b)?;
            }
            // The second surface goes (its image handle with it); the
            // first still shows the image.
            b = None;
            moved.set(false);
            for _ in 0..30 {
                step(&mut a, &mut b)?;
            }
            Ok(())
        };
        if let Err(error) = run() {
            panic!("{config:?}: {error}");
        }
        moved.set(false);
        shown.set(true);
    }
}
