//! Regression tests for partial repaint.
//!
//! The GPU is replaced by a CPU stand-in that is exact about *which* pixels
//! a quad can touch, not about their colors: each pixel holds a hash of
//! every quad whose footprint covers it, mixed in draw order (as blending
//! is order dependent). The footprint is the one the shader rasterizes:
//! rects and images grown by 1px for anti-aliasing, glyphs and fillets
//! exact, cut to the quad's clip. A pixel left stale by a repaint region
//! that is too small then differs from a full redraw.
//!
//! A simulated swapchain hands out back buffers whose reported age matches
//! their contents; buffers never presented hold garbage. Every presented
//! frame must equal a full redraw of the same display list, pixel for
//! pixel, for every swapchain shape tried.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::time::{Duration, Instant};

use shellous_gfx::Quad;
use shellous_reactive::{Signal, signal};
use shellous_ui::{
    Animate, Corner, Corners, Damage, Font, Image, Ui, View, column, fillet, look, motion, rect,
    show, text, zstack,
};
use shellous_wayland::{Rect, Rgba, Size};

use super::{DAMAGE_HISTORY, DamageHistory, changed_rect};

// ---------------------------------------------------------------------------
// Pure buffer-age logic.

fn r(x: i32, y: i32, w: u32, h: u32) -> Rect {
    Rect::new(x, y, w, h)
}

const ALL: Rect = Rect::new(0, 0, 100, 100);

/// An age callback that must not be called.
fn no_age() -> Result<u32, ()> {
    panic!("buffer age asked when it does not matter")
}

#[test]
fn region_for_every_age_from_0_to_6() {
    let mut history = DamageHistory::default();
    // Oldest to newest.
    for frame in [r(0, 0, 10, 10), r(50, 0, 10, 10), r(0, 50, 10, 10)] {
        assert!(history.record(Some(frame), ALL, false, false));
    }
    let changed = Some(r(90, 90, 5, 5));
    let region =
        |age: u32| history.region(changed, ALL, false, false, || Ok::<_, ()>(age)).unwrap();

    // 0: contents unknown.
    assert_eq!(region(0), Some(ALL));
    // 1: the buffer holds the last frame.
    assert_eq!(region(1), changed);
    // Each older age adds the next older frame.
    assert_eq!(region(2), Some(r(0, 50, 95, 45)));
    assert_eq!(region(3), Some(r(0, 0, 95, 95)));
    assert_eq!(region(4), Some(r(0, 0, 95, 95)));
    // Older than the three frames known: everything.
    assert_eq!(region(5), Some(ALL));
    assert_eq!(region(6), Some(ALL));
}

#[test]
fn history_too_short_means_full_redraw() {
    // Nothing recorded yet: only age 1 can be trusted.
    let empty = DamageHistory::default();
    let changed = Some(r(1, 1, 2, 2));
    for age in 0..=6 {
        let region = empty.region(changed, ALL, false, false, || Ok::<_, ()>(age)).unwrap();
        assert_eq!(region, if age == 1 { changed } else { Some(ALL) }, "age {age}");
    }

    // The history keeps DAMAGE_HISTORY frames: the oldest usable age is one more.
    let mut full = DamageHistory::default();
    for _ in 0..10 {
        full.record(Some(r(0, 0, 1, 1)), ALL, false, false);
    }
    let max_age = (DAMAGE_HISTORY + 1) as u32;
    let region = |age| full.region(changed, ALL, false, false, || Ok::<_, ()>(age)).unwrap();
    assert_eq!(region(max_age), Some(r(0, 0, 3, 3)));
    assert_eq!(region(max_age + 1), Some(ALL));
}

#[test]
fn frames_that_changed_nothing_stay_in_the_history() {
    let mut history = DamageHistory::default();
    history.record(Some(r(0, 0, 10, 10)), ALL, false, false);
    // An animation frame that moved less than a pixel: presented, nothing drawn.
    assert!(history.record(None, ALL, false, true));
    let region = |age| history.region(None, ALL, false, true, || Ok::<_, ()>(age)).unwrap();
    assert_eq!(region(1), None, "the buffer is current: nothing to draw");
    assert_eq!(region(2), None, "the frame before changed nothing either");
    assert_eq!(region(3), Some(r(0, 0, 10, 10)));
}

#[test]
fn full_frames_and_unpresented_frames() {
    let mut history = DamageHistory::default();
    // `full` (on_draw) never asks the age and counts as everything.
    assert_eq!(history.region(None, ALL, true, false, no_age), Ok(Some(ALL)));
    assert!(history.record(None, ALL, true, false));
    // Nothing changed, nothing animating: not presented, not recorded.
    assert_eq!(history.region(None, ALL, false, false, no_age), Ok(None));
    assert!(!history.record(None, ALL, false, false));
    let region = history.region(Some(r(0, 0, 1, 1)), ALL, false, false, || Ok::<_, ()>(2)).unwrap();
    assert_eq!(region, Some(ALL), "the full frame is still the newest");
}

#[test]
fn damage_to_one_rect() {
    assert_eq!(changed_rect(Damage::None, ALL), None);
    assert_eq!(changed_rect(Damage::Full, ALL), Some(ALL));
    let distant = [r(0, 0, 2, 2), r(90, 95, 10, 5)];
    assert_eq!(changed_rect(Damage::Partial(&distant), ALL), Some(r(0, 0, 100, 100)));
}

// ---------------------------------------------------------------------------
// CPU stand-in for the GPU.

/// What the cleared buffer holds.
const CLEAR: u64 = 0;

fn quad_hash(q: &Quad) -> u64 {
    let mut h = DefaultHasher::new();
    for v in q.rect.iter().chain(&q.color).chain(&q.border_color).chain(&q.data).chain(&q.clip) {
        v.to_bits().hash(&mut h);
    }
    (q.border_width.to_bits(), q.kind).hash(&mut h);
    h.finish()
}

fn blend(below: u64, quad: u64) -> u64 {
    (below.rotate_left(17) ^ quad).wrapping_mul(0x9e37_79b9_7f4a_7c15)
}

/// Pixels whose centre lies in `lo..hi`, within `0..max`.
fn centres(lo: f32, hi: f32, max: u32) -> Range<u32> {
    let start = (lo - 0.5).ceil().max(0.0) as u32;
    let end = ((hi - 0.5).ceil().max(0.0) as u32).min(max);
    start..end.max(start)
}

fn intersect(a: Range<u32>, b: Range<u32>) -> Range<u32> {
    let start = a.start.max(b.start);
    start..a.end.min(b.end).max(start)
}

/// Draws `quads` into `region` of `px` (a `size` buffer), after clearing
/// it: what `glScissor` + `glClear` + the quad draw do.
fn paint(px: &mut [u64], size: Size, quads: &[Quad], region: Rect) {
    let rx =
        region.x.max(0) as u32..(region.x + region.width as i32).clamp(0, size.width as i32) as u32;
    let ry = region.y.max(0) as u32
        ..(region.y + region.height as i32).clamp(0, size.height as i32) as u32;
    for y in ry.clone() {
        for x in rx.clone() {
            px[(y * size.width + x) as usize] = CLEAR;
        }
    }
    for q in quads {
        let [x, y, w, h] = q.rect;
        // The vertex shader grows rects and images by 1px for their edge.
        let grow = if matches!(q.base_kind(), Quad::RECT | Quad::IMAGE) { 1.0 } else { 0.0 };
        let mut xs = intersect(centres(x - grow, x + w + grow, size.width), rx.clone());
        let mut ys = intersect(centres(y - grow, y + h + grow, size.height), ry.clone());
        let c = q.clip;
        if c[2] > c[0] {
            xs = intersect(xs, centres(c[0], c[2], size.width));
            ys = intersect(ys, centres(c[1], c[3], size.height));
        }
        let hash = quad_hash(q);
        for py in ys {
            for px_x in xs.clone() {
                let p = &mut px[(py * size.width + px_x) as usize];
                *p = blend(*p, hash);
            }
        }
    }
}

/// Distinct junk per buffer and pixel, so a pixel not repainted shows.
fn garbage(seed: u64, len: usize) -> Vec<u64> {
    (0..len as u64).map(|i| blend(seed.wrapping_mul(0x1234_5678_9abc), i) | 1).collect()
}

/// Which buffer the swapchain hands out next.
#[derive(Debug, Clone)]
enum Policy {
    /// `n` buffers in turn: every age is `n` once warm.
    RoundRobin(usize),
    /// These buffer indices, cycled: irregular ages, repeats included.
    Sequence(Vec<usize>),
}

#[derive(Debug, Clone)]
struct ChainConfig {
    policy: Policy,
    /// False: the driver has no `EGL_EXT_buffer_age` and says 0.
    reports_age: bool,
}

impl ChainConfig {
    fn all() -> Vec<Self> {
        let mut configs: Vec<_> =
            (1..=6).map(|n| Self { policy: Policy::RoundRobin(n), reports_age: true }).collect();
        configs.push(Self { policy: Policy::RoundRobin(3), reports_age: false });
        // Ages 1, 2, 3, 4 and older than the history, out of order.
        let seq = vec![0, 1, 0, 2, 2, 1, 3, 0, 4, 5, 1, 1, 2, 0, 5, 3, 4, 4, 0, 2];
        configs.push(Self { policy: Policy::Sequence(seq), reports_age: true });
        configs
    }

    fn buffers(&self) -> usize {
        match &self.policy {
            Policy::RoundRobin(n) => *n,
            Policy::Sequence(seq) => seq.iter().max().map_or(1, |m| m + 1),
        }
    }
}

struct Swapchain {
    config: ChainConfig,
    size: Size,
    buffers: Vec<Vec<u64>>,
    /// The frame number each buffer was last presented as.
    presented_at: Vec<Option<u64>>,
    frame: u64,
    step: usize,
    resizes: u64,
}

impl Swapchain {
    fn new(config: ChainConfig, size: Size) -> Self {
        let n = config.buffers();
        let mut chain = Self {
            config,
            size,
            buffers: Vec::new(),
            presented_at: vec![None; n],
            frame: 0,
            step: 0,
            resizes: 0,
        };
        chain.reallocate();
        chain
    }

    fn reallocate(&mut self) {
        let len = (self.size.width * self.size.height) as usize;
        self.resizes += 1;
        let n = self.presented_at.len();
        self.buffers = (0..n).map(|i| garbage(self.resizes * 100 + i as u64, len)).collect();
    }

    /// New buffers at `size`, holding garbage. `stale_ages`: the driver
    /// keeps reporting the old ages anyway (a hostile driver: only a full
    /// redraw after the resize keeps the picture right).
    fn resize(&mut self, size: Size, stale_ages: bool) {
        self.size = size;
        self.reallocate();
        if !stale_ages {
            self.presented_at.fill(None);
        }
    }

    fn back(&self) -> usize {
        match &self.config.policy {
            Policy::RoundRobin(n) => self.step % n,
            Policy::Sequence(seq) => seq[self.step % seq.len()],
        }
    }

    fn age(&self, buffer: usize) -> u32 {
        match self.presented_at[buffer] {
            Some(at) if self.config.reports_age => (self.frame + 1 - at) as u32,
            _ => 0,
        }
    }

    fn present(&mut self, buffer: usize) {
        self.frame += 1;
        self.presented_at[buffer] = Some(self.frame);
        self.step += 1;
    }
}

#[derive(Debug, Default, Clone, Copy)]
struct Stats {
    presented: u32,
    /// Presented frames that repainted less than the whole buffer.
    partial: u32,
    /// Presented frames that drew nothing (the buffer was current).
    nothing_drawn: u32,
    /// Most damage rects one frame reported.
    max_rects: usize,
}

/// One surface: a mounted view drawn the way `paint_view` draws it.
struct Surface {
    ui: Ui,
    history: DamageHistory,
    chain: Swapchain,
    size: Size,
    scale: f64,
    now: Instant,
    frames: u32,
    stats: Stats,
    /// Self-test of the harness: repaint only this frame's damage, ignoring
    /// the buffer's age.
    broken: bool,
}

fn buffer_size(size: Size, scale: f64) -> Size {
    let s = |v: u32| (f64::from(v) * scale).round() as u32;
    Size::new(s(size.width), s(size.height))
}

impl Surface {
    fn new(view: impl View, size: Size, scale: f64, chain: ChainConfig, now: Instant) -> Self {
        Self {
            ui: Ui::new(view),
            history: DamageHistory::default(),
            chain: Swapchain::new(chain, buffer_size(size, scale)),
            size,
            scale,
            now,
            frames: 0,
            stats: Stats::default(),
            broken: false,
        }
    }

    fn set_size(&mut self, size: Size, stale_ages: bool) {
        self.size = size;
        self.chain.resize(buffer_size(size, self.scale), stale_ages);
    }

    fn set_scale(&mut self, scale: f64, stale_ages: bool) {
        self.scale = scale;
        self.chain.resize(buffer_size(self.size, scale), stale_ages);
    }

    /// Draws one frame at the current time, then moves the clock on by
    /// one 120 Hz frame. Errors describe the first wrong pixel.
    fn frame(&mut self) -> Result<(), String> {
        let buffer = buffer_size(self.size, self.scale);
        assert_eq!(self.chain.size, buffer, "harness: swapchain not resized");
        let everything = Rect::from_size(buffer);
        let animating = self.ui.is_animating();
        let back = self.chain.back();
        let age = self.chain.age(back);
        let frame = self.frames;
        let broken = self.broken;
        let Self { ui, history, chain, stats, .. } = self;

        let result = ui.paint_at(self.now, self.size, self.scale, |quads, damage, _atlas| {
            if let Damage::Partial(rects) = damage {
                stats.max_rects = stats.max_rects.max(rects.len());
            }
            let changed = changed_rect(damage, everything);
            let region = if broken {
                if DamageHistory::presents(changed, false, animating) { changed } else { None }
            } else {
                history.region(changed, everything, false, animating, || Ok::<_, ()>(age)).unwrap()
            };
            if let Some(region) = region {
                paint(&mut chain.buffers[back], buffer, quads, region);
            }
            if !history.record(changed, everything, false, animating) {
                return Ok(false);
            }
            stats.presented += 1;
            match region {
                None => stats.nothing_drawn += 1,
                Some(r) if r != everything => stats.partial += 1,
                Some(_) => {}
            }
            let mut fresh = vec![CLEAR; (buffer.width * buffer.height) as usize];
            paint(&mut fresh, buffer, quads, everything);
            if let Some(i) = chain.buffers[back].iter().zip(&fresh).position(|(a, b)| a != b) {
                let (x, y) = (i as u32 % buffer.width, i as u32 / buffer.width);
                return Err(format!(
                    "frame {frame}: pixel ({x}, {y}) stale after repainting {region:?} of a buffer \
                     of age {age} ({buffer:?}); this frame's damage: {damage:?}"
                ));
            }
            Ok(true)
        });
        self.frames += 1;
        self.now += Duration::from_micros(8333);
        if result? {
            self.chain.present(back);
        }
        Ok(())
    }

    fn run(&mut self, frames: u32) -> Result<(), String> {
        (0..frames).try_for_each(|_| self.frame())
    }
}

/// Runs `script` on a fresh surface showing `view()` for every swapchain
/// shape, and fails naming the shape that went wrong.
fn for_each_chain<V: View>(
    size: Size,
    scale: f64,
    view: impl Fn() -> V,
    script: impl Fn(&mut Surface) -> Result<(), String>,
) -> Vec<(ChainConfig, Stats)> {
    ChainConfig::all()
        .into_iter()
        .map(|config| {
            let mut surface = Surface::new(view(), size, scale, config.clone(), Instant::now());
            if let Err(error) = script(&mut surface) {
                panic!("{config:?}: {error}");
            }
            (config, surface.stats)
        })
        .collect()
}

fn hex(v: u32) -> Rgba {
    Rgba::hex(v)
}

fn font() -> Font {
    Font::from_static(include_bytes!("../../examples/assets/VioletSans-Regular.otf"))
        .expect("bundled font")
}

/// A box gliding left and right, changing color: the common case.
fn glider(right: Signal<bool>) -> impl View {
    rect().size(320, 120).background(hex(0x1e1e2eff)).child(
        rect()
            .size(40, 40)
            .radius(8)
            .background(
                (move || if right.get() { hex(0xf38ba8ff) } else { hex(0xa6e3a1ff) })
                    .animate(motion::NORMAL),
            )
            .translate_x((move || if right.get() { 260.0 } else { 0.0 }).animate(motion::NORMAL))
            .translate_y((move || if right.get() { 60.0 } else { 10.0 }).animate(motion::NORMAL)),
    )
}

// ---------------------------------------------------------------------------
// The harness catches what it is meant to catch.

#[test]
fn harness_catches_a_repaint_that_ignores_buffer_age() {
    let right = signal(false);
    let config = ChainConfig { policy: Policy::RoundRobin(2), reports_age: true };
    let mut surface = Surface::new(glider(right), Size::new(320, 120), 1.0, config, Instant::now());
    surface.broken = true;
    surface.run(3).unwrap();
    right.set(true);
    let error =
        surface.run(40).expect_err("repainting only this frame's damage leaves stale pixels");
    assert!(error.contains("stale"), "{error}");
}

// ---------------------------------------------------------------------------
// Swapchain shapes.

#[test]
fn buffer_ages_0_through_6_and_short_history() {
    let right = signal(false);
    let results = for_each_chain(
        Size::new(320, 120),
        1.5,
        || glider(right),
        |s| {
            s.run(3)?;
            for _ in 0..4 {
                right.update(|r| *r = !*r);
                s.run(30)?;
            }
            Ok(())
        },
    );
    for (config, stats) in results {
        assert!(stats.presented > 100, "{config:?}: {stats:?}");
        match (&config.policy, config.reports_age) {
            // Ages up to the history length + 1 repaint only what changed.
            (Policy::RoundRobin(n), true) if *n <= DAMAGE_HISTORY + 1 => {
                assert!(stats.partial > stats.presented / 2, "{config:?}: {stats:?}");
            }
            // Age 6: older than the history, always drawn in full.
            (Policy::RoundRobin(_), true) => assert_eq!(stats.partial, 0, "{config:?}: {stats:?}"),
            // Age 0 (unknown): always drawn in full.
            (_, false) => assert_eq!(stats.partial, 0, "{config:?}: {stats:?}"),
            (Policy::Sequence(_), true) => assert!(stats.partial > 0, "{config:?}: {stats:?}"),
        }
    }
}

// ---------------------------------------------------------------------------
// Size and scale changes.

#[test]
fn resizing_during_animations() {
    let right = signal(false);
    for stale_ages in [false, true] {
        for_each_chain(
            Size::new(320, 120),
            1.0,
            || glider(right),
            |s| {
                s.run(2)?;
                right.set(true);
                s.run(5)?;
                // Mid-glide: grow, shrink (the box ends up partly outside),
                // grow back, each with a few frames between.
                for size in [
                    Size::new(400, 160),
                    Size::new(200, 80),
                    Size::new(321, 121),
                    Size::new(320, 120),
                ] {
                    s.set_size(size, stale_ages);
                    s.run(4)?;
                }
                right.set(false);
                s.run(3)?;
                s.set_size(Size::new(360, 100), stale_ages);
                s.run(30)
            },
        );
    }
}

#[test]
fn fractional_scale_changes() {
    let right = signal(false);
    for stale_ages in [false, true] {
        for_each_chain(
            Size::new(320, 120),
            1.0,
            || glider(right),
            |s| {
                s.run(2)?;
                for (i, scale) in [1.25, 1.5, 1.75, 2.0, 1.5, 1.2, 1.0].into_iter().enumerate() {
                    if i % 2 == 0 {
                        right.update(|r| *r = !*r);
                    }
                    s.run(3)?;
                    s.set_scale(scale, stale_ages);
                    s.run(3)?;
                }
                s.run(30)
            },
        );
    }
}

// ---------------------------------------------------------------------------
// Elements moving, leaving and overlapping.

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
