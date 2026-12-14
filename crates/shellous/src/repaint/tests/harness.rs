//! A CPU stand-in for the GPU, a simulated swapchain, and the views the
//! scenarios draw.

use super::*;

/// What the cleared buffer holds.
pub(super) const CLEAR: u64 = 0;

pub(super) fn quad_hash(q: &Quad) -> u64 {
    let mut h = DefaultHasher::new();
    for v in q.rect.iter().chain(&q.color).chain(&q.border_color).chain(&q.data).chain(&q.clip) {
        v.to_bits().hash(&mut h);
    }
    (q.border_width.to_bits(), q.kind).hash(&mut h);
    h.finish()
}

pub(super) fn blend(below: u64, quad: u64) -> u64 {
    (below.rotate_left(17) ^ quad).wrapping_mul(0x9e37_79b9_7f4a_7c15)
}

/// Pixels whose centre lies in `lo..hi`, within `0..max`.
pub(super) fn centres(lo: f32, hi: f32, max: u32) -> Range<u32> {
    let start = (lo - 0.5).ceil().max(0.0) as u32;
    let end = ((hi - 0.5).ceil().max(0.0) as u32).min(max);
    start..end.max(start)
}

pub(super) fn intersect(a: Range<u32>, b: Range<u32>) -> Range<u32> {
    let start = a.start.max(b.start);
    start..a.end.min(b.end).max(start)
}

/// Draws `quads` into `region` of `px` (a `size` buffer), after clearing
/// it: what `glScissor` + `glClear` + the quad draw do.
pub(super) fn paint(px: &mut [u64], size: Size, quads: &[Quad], region: Rect) {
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
pub(super) fn garbage(seed: u64, len: usize) -> Vec<u64> {
    (0..len as u64).map(|i| blend(seed.wrapping_mul(0x1234_5678_9abc), i) | 1).collect()
}

/// Which buffer the swapchain hands out next.
#[derive(Debug, Clone)]
pub(super) enum Policy {
    /// `n` buffers in turn: every age is `n` once warm.
    RoundRobin(usize),
    /// These buffer indices, cycled: irregular ages, repeats included.
    Sequence(Vec<usize>),
}

#[derive(Debug, Clone)]
pub(super) struct ChainConfig {
    pub(super) policy: Policy,
    /// False: the driver has no `EGL_EXT_buffer_age` and says 0.
    pub(super) reports_age: bool,
}

impl ChainConfig {
    pub(super) fn all() -> Vec<Self> {
        let mut configs: Vec<_> =
            (1..=6).map(|n| Self { policy: Policy::RoundRobin(n), reports_age: true }).collect();
        configs.push(Self { policy: Policy::RoundRobin(3), reports_age: false });
        // Ages 1, 2, 3, 4 and older than the history, out of order.
        let seq = vec![0, 1, 0, 2, 2, 1, 3, 0, 4, 5, 1, 1, 2, 0, 5, 3, 4, 4, 0, 2];
        configs.push(Self { policy: Policy::Sequence(seq), reports_age: true });
        configs
    }

    pub(super) fn buffers(&self) -> usize {
        match &self.policy {
            Policy::RoundRobin(n) => *n,
            Policy::Sequence(seq) => seq.iter().max().map_or(1, |m| m + 1),
        }
    }
}

pub(super) struct Swapchain {
    pub(super) config: ChainConfig,
    pub(super) size: Size,
    pub(super) buffers: Vec<Vec<u64>>,
    /// The frame number each buffer was last presented as.
    pub(super) presented_at: Vec<Option<u64>>,
    pub(super) frame: u64,
    pub(super) step: usize,
    pub(super) resizes: u64,
}

impl Swapchain {
    pub(super) fn new(config: ChainConfig, size: Size) -> Self {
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

    pub(super) fn reallocate(&mut self) {
        let len = (self.size.width * self.size.height) as usize;
        self.resizes += 1;
        let n = self.presented_at.len();
        self.buffers = (0..n).map(|i| garbage(self.resizes * 100 + i as u64, len)).collect();
    }

    /// New buffers at `size`, holding garbage. `stale_ages`: the driver
    /// keeps reporting the old ages anyway (a hostile driver: only a full
    /// redraw after the resize keeps the picture right).
    pub(super) fn resize(&mut self, size: Size, stale_ages: bool) {
        self.size = size;
        self.reallocate();
        if !stale_ages {
            self.presented_at.fill(None);
        }
    }

    pub(super) fn back(&self) -> usize {
        match &self.config.policy {
            Policy::RoundRobin(n) => self.step % n,
            Policy::Sequence(seq) => seq[self.step % seq.len()],
        }
    }

    pub(super) fn age(&self, buffer: usize) -> u32 {
        match self.presented_at[buffer] {
            Some(at) if self.config.reports_age => (self.frame + 1 - at) as u32,
            _ => 0,
        }
    }

    pub(super) fn present(&mut self, buffer: usize) {
        self.frame += 1;
        self.presented_at[buffer] = Some(self.frame);
        self.step += 1;
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub(super) struct Stats {
    pub(super) presented: u32,
    /// Presented frames that repainted less than the whole buffer.
    pub(super) partial: u32,
    /// Presented frames that drew nothing (the buffer was current).
    pub(super) nothing_drawn: u32,
    /// Most damage rects one frame reported.
    pub(super) max_rects: usize,
}

/// One surface: a mounted view drawn the way `paint_view` draws it.
pub(super) struct Surface {
    pub(super) ui: Ui,
    pub(super) history: DamageHistory,
    pub(super) chain: Swapchain,
    pub(super) size: Size,
    pub(super) scale: f64,
    pub(super) now: Instant,
    pub(super) frames: u32,
    pub(super) stats: Stats,
    /// Self-test of the harness: repaint only this frame's damage, ignoring
    /// the buffer's age.
    pub(super) broken: bool,
}

pub(super) fn buffer_size(size: Size, scale: f64) -> Size {
    let s = |v: u32| (f64::from(v) * scale).round() as u32;
    Size::new(s(size.width), s(size.height))
}

impl Surface {
    pub(super) fn new(
        view: impl View,
        size: Size,
        scale: f64,
        chain: ChainConfig,
        now: Instant,
    ) -> Self {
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

    pub(super) fn set_size(&mut self, size: Size, stale_ages: bool) {
        self.size = size;
        self.chain.resize(buffer_size(size, self.scale), stale_ages);
    }

    pub(super) fn set_scale(&mut self, scale: f64, stale_ages: bool) {
        self.scale = scale;
        self.chain.resize(buffer_size(self.size, scale), stale_ages);
    }

    /// Draws one frame at the current time, then moves the clock on by
    /// one 120 Hz frame. Errors describe the first wrong pixel.
    pub(super) fn frame(&mut self) -> Result<(), String> {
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

    pub(super) fn run(&mut self, frames: u32) -> Result<(), String> {
        (0..frames).try_for_each(|_| self.frame())
    }
}

/// Runs `script` on a fresh surface showing `view()` for every swapchain
/// shape, and fails naming the shape that went wrong.
pub(super) fn for_each_chain<V: View>(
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

pub(super) fn hex(v: u32) -> Rgba {
    Rgba::hex(v)
}

pub(super) fn font() -> Font {
    Font::from_static(include_bytes!("../../../examples/assets/VioletSans-Regular.otf"))
        .expect("bundled font")
}

/// A box gliding left and right, changing color: the common case.
pub(super) fn glider(right: Signal<bool>) -> impl View {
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
