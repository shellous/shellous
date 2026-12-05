/// RGBA color with straight (non-premultiplied) alpha, components in `0.0..=1.0`.
///
/// Channels are sRGB-encoded, as in CSS and hex codes, and are written to the
/// framebuffer as-is. Blending and [`Rgba::lerp`] therefore happen in sRGB
/// space, which matches how browsers and most toolkits blend.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Rgba {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Rgba {
    pub const TRANSPARENT: Self = Self::new(0.0, 0.0, 0.0, 0.0);
    pub const BLACK: Self = Self::new(0.0, 0.0, 0.0, 1.0);
    pub const WHITE: Self = Self::new(1.0, 1.0, 1.0, 1.0);

    pub const fn new(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self { r, g, b, a }
    }

    /// From 8-bit `0xRRGGBBAA` hex, e.g. `Rgba::hex(0x1e1e2eff)`.
    pub const fn hex(rgba: u32) -> Self {
        Self::new(channel(rgba, 24), channel(rgba, 16), channel(rgba, 8), channel(rgba, 0))
    }

    /// The same color with alpha `a`, e.g. a dimmed `TEXT.with_alpha(0.6)`.
    pub const fn with_alpha(self, a: f32) -> Self {
        Self { a, ..self }
    }

    /// Color channels multiplied by alpha, as Wayland compositors expect.
    pub fn premultiplied(self) -> Self {
        Self::new(self.r * self.a, self.g * self.a, self.b * self.a, self.a)
    }

    /// Linear blend: `t = 0` gives `self`, `t = 1` gives `other`.
    pub fn lerp(self, other: Self, t: f32) -> Self {
        let mix = |a: f32, b: f32| a + (b - a) * t;
        Self::new(
            mix(self.r, other.r),
            mix(self.g, other.g),
            mix(self.b, other.b),
            mix(self.a, other.a),
        )
    }
}

const fn channel(rgba: u32, shift: u32) -> f32 {
    ((rgba >> shift) & 0xff) as f32 / 255.0
}
