//! Instanced quads in one shader and one draw call:
//! - rounded rectangles with optional border: the fragment shader evaluates a
//!   signed distance to the rounded box (one radius per corner), giving exact
//!   anti-aliased edges at any (fractional) scale without tessellation;
//! - glyphs: a coverage lookup in the glyph atlas texture;
//! - fillets: a square minus a quarter circle, the piece that makes a concave
//!   (inward) corner where a panel meets another edge;
//! - images: a texture lookup clipped to a rounded box.
//!
//! All kinds share the instance format, so a display list mixing them draws
//! in order and z-order comes for free. The format is 88 bytes: fields one
//! kind does not need are reused by another (`data`, `border_color`).
//!
//! It is one draw call, unless images with different textures are drawn:
//! the list is then split where the bound image texture has to change.

mod renderer; // the GL objects that draw quads
mod shader; // the vertex and fragment shaders

pub(crate) use renderer::QuadRenderer;
use shellous_types::{Corner, Rect, Rgba};

/// One rounded rectangle or glyph, in buffer pixels (origin top-left).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Quad {
    /// x, y, width, height.
    pub rect: [f32; 4],
    /// Fill (or glyph color), premultiplied alpha.
    pub color: [f32; 4],
    /// Border, premultiplied alpha. Ignored when `border_width` is 0.
    /// Images: the texture region shown, `u0, v0, u1, v1`.
    pub border_color: [f32; 4],
    /// Border thickness, drawn inside the rect.
    pub border_width: f32,
    /// Rects and images: corner radii, top-left, top-right, bottom-right,
    /// bottom-left, each clamped to half the shorter side. Glyphs: atlas
    /// `u0, v0, u1, v1`. Fillets: the filled corner in `data[0]` (0 top-left,
    /// 1 top-right, 2 bottom-right, 3 bottom-left).
    pub data: [f32; 4],
    /// [`Quad::RECT`], [`Quad::GLYPH`], [`Quad::FILLET`] or [`Quad::IMAGE`]
    /// in the low 8 bits. Images: the image id in the high 24 bits.
    pub kind: u32,
    /// Only the part inside `x0, y0, x1, y1` is drawn (a clipping
    /// ancestor). All zero: not clipped. See [`Quad::clipped`].
    pub clip: [f32; 4],
}

const _: () = assert!(size_of::<Quad>() == 88);

impl Quad {
    /// `kind` of a rounded rect.
    pub const RECT: u32 = 0;
    /// `kind` of a glyph.
    pub const GLYPH: u32 = 1;
    /// `kind` of a fillet.
    pub const FILLET: u32 = 2;
    /// `kind` of an image.
    pub const IMAGE: u32 = 3;

    /// An image's region `uv` (`u0, v0, u1, v1`, 0 to 1) stretched over
    /// `rect`, faded by `opacity`. `image` is a
    /// [`shellous_image::Image::id`]; its pixels are uploaded on first draw.
    /// Round its corners with [`Quad::radii`].
    pub fn image(rect: [f32; 4], uv: [f32; 4], image: u32, opacity: f32) -> Self {
        debug_assert!(image <= shellous_image::MAX_ID);
        let kind = Self::IMAGE | (image << 8);
        Self { rect, color: [opacity; 4], border_color: uv, kind, ..Self::default() }
    }

    /// The kind alone, without an image id.
    pub fn base_kind(&self) -> u32 {
        self.kind & 0xff
    }

    /// The image this quad shows, if it is an image.
    pub fn image_id(&self) -> Option<u32> {
        (self.base_kind() == Self::IMAGE).then_some(self.kind >> 8)
    }

    /// A filled rect. `color` is straight alpha; it is premultiplied here.
    pub fn new(x: f32, y: f32, width: f32, height: f32, color: Rgba) -> Self {
        Self {
            rect: [x, y, width, height],
            color: premul(color),
            kind: Self::RECT,
            ..Self::default()
        }
    }

    /// A glyph bitmap drawn from the atlas at `uv`, tinted with `color`.
    /// Place it on whole pixels, at the bitmap's size, for exact sampling.
    pub fn glyph(rect: [f32; 4], uv: [f32; 4], color: Rgba) -> Self {
        Self { rect, data: uv, color: premul(color), kind: Self::GLYPH, ..Self::default() }
    }

    /// A fillet filling the `filled` corner of its box: the box minus a
    /// quarter circle (radius: the shorter side) centred on the opposite
    /// corner. Placed against a panel, it continues the panel's edge into a
    /// concave curve. Snap it to whole pixels: its straight edges are not
    /// anti-aliased, so it joins its neighbours without a seam.
    pub fn fillet(x: f32, y: f32, width: f32, height: f32, color: Rgba, filled: Corner) -> Self {
        let corner = match filled {
            Corner::TopLeft => 0.0,
            Corner::TopRight => 1.0,
            Corner::BottomRight => 2.0,
            Corner::BottomLeft => 3.0,
        };
        let data = [corner, 0.0, 0.0, 0.0];
        Self {
            rect: [x, y, width, height],
            color: premul(color),
            data,
            kind: Self::FILLET,
            ..Self::default()
        }
    }

    /// The same radius on every corner.
    pub fn radius(self, radius: f32) -> Self {
        self.radii([radius; 4])
    }

    /// Corner radii: top-left, top-right, bottom-right, bottom-left.
    pub fn radii(mut self, radii: [f32; 4]) -> Self {
        debug_assert!(
            matches!(self.base_kind(), Self::RECT | Self::IMAGE),
            "only rects and images have corners"
        );
        self.data = radii;
        self
    }

    pub fn border(mut self, width: f32, color: Rgba) -> Self {
        debug_assert_ne!(self.base_kind(), Self::IMAGE, "images have no border; draw one on top");
        self.border_width = width;
        self.border_color = premul(color);
        self
    }

    /// Clipped to `clip` (`x0, y0, x1, y1`, buffer pixels): nothing outside
    /// it is drawn. Clip edges are hard, so keep them on whole pixels.
    /// `None` if the quad lies entirely outside (with its 1px anti-aliasing
    /// margin): it need not be drawn at all.
    pub fn clipped(mut self, clip: [f32; 4]) -> Option<Self> {
        let [x, y, w, h] = self.rect;
        let outside = x + w + 1.0 <= clip[0]
            || y + h + 1.0 <= clip[1]
            || x - 1.0 >= clip[2]
            || y - 1.0 >= clip[3];
        if outside || clip[2] <= clip[0] || clip[3] <= clip[1] {
            return None;
        }
        self.clip = clip;
        Some(self)
    }

    /// Multiplies fill and border by `opacity` (premultiplied, so all channels).
    pub fn with_opacity(mut self, opacity: f32) -> Self {
        self.color = self.color.map(|c| c * opacity);
        if self.base_kind() != Self::IMAGE {
            self.border_color = self.border_color.map(|c| c * opacity);
        }
        self
    }
}

fn premul(c: Rgba) -> [f32; 4] {
    let p = c.premultiplied();
    [p.r, p.g, p.b, p.a]
}

/// New glyph pixels for the atlas texture: the whole atlas image plus the
/// region that changed. Only `dirty` is uploaded.
#[derive(Debug, Clone, Copy)]
pub struct AtlasUpload<'a> {
    /// Side of the square atlas, pixels.
    pub size: u32,
    /// Row-major 8-bit coverage, `size * size` bytes.
    pub pixels: &'a [u8],
    pub dirty: Rect,
}
