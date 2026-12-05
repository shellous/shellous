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

use std::collections::HashMap;
use std::ffi::CString;
use std::mem::{offset_of, size_of};
use std::ptr;

use shellous_types::{Corner, Rect, Rgba};

use crate::error::GfxError;
use crate::gl::{self, Gles2, types::*};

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

const VERTEX: &str = r"#version 300 es
layout(location = 0) in vec4 a_rect;
layout(location = 1) in vec4 a_color;
layout(location = 2) in vec4 a_border_color; // image: uv
layout(location = 3) in float a_border_width;
layout(location = 4) in vec4 a_data; // rect, image: corner radii; glyph: uv; fillet: corner
layout(location = 5) in uint a_kind; // low 8 bits; images keep their id above
layout(location = 6) in vec4 a_clip; // x0, y0, x1, y1; all zero: none

uniform vec2 u_viewport;

out vec2 v_local;
out vec2 v_half;
out vec4 v_color;
out vec4 v_border_color;
out float v_border_width;
out vec4 v_data;
out vec2 v_uv;
flat out uint v_kind;
// Buffer-pixel position, and the clip rect it must lie in.
out vec2 v_pos;
flat out vec4 v_clip;

const uint KIND_RECT = 0u;
const uint KIND_GLYPH = 1u;
const uint KIND_FILLET = 2u;
const uint KIND_IMAGE = 3u;

void main() {
    uint kind = a_kind & 0xffu;
    // Triangle strip corners: (0,0) (1,0) (0,1) (1,1).
    vec2 corner = vec2(float(gl_VertexID & 1), float(gl_VertexID >> 1));
    bool glyph = kind == KIND_GLYPH;
    // Rects and images grow by 1px so the anti-aliased edge is not clipped;
    // glyphs map their bitmap 1:1, and fillets keep hard straight edges.
    float grow = kind == KIND_RECT || kind == KIND_IMAGE ? 1.0 : 0.0;
    vec2 pos = a_rect.xy - grow + corner * (a_rect.zw + 2.0 * grow);

    v_half = a_rect.zw * 0.5;
    v_local = pos - (a_rect.xy + v_half);
    v_color = a_color;
    v_border_color = a_border_color;
    v_border_width = a_border_width;
    // Glyphs: this corner's atlas coordinate. Rects, fillets: as given, the
    // same at every vertex.
    v_data = glyph ? vec4(mix(a_data.xy, a_data.zw, corner), 0.0, 0.0) : a_data;
    // Images: the uv of this (grown) corner, a hair outside the region; the
    // texture clamps to its edge.
    v_uv = mix(a_border_color.xy, a_border_color.zw, (pos - a_rect.xy) / max(a_rect.zw, vec2(1.0)));
    v_kind = kind;
    v_pos = pos;
    v_clip = a_clip;

    vec2 ndc = pos / u_viewport * 2.0 - 1.0;
    gl_Position = vec4(ndc.x, -ndc.y, 0.0, 1.0);
}
";

const FRAGMENT: &str = r"#version 300 es
// Full precision: positions, clip edges and texel addresses on a 4K
// surface are past what mediump (possibly fp16) represents exactly.
precision highp float;

uniform sampler2D u_atlas;
uniform sampler2D u_image;

in vec2 v_local;
in vec2 v_half;
in vec4 v_color;
in vec4 v_border_color;
in float v_border_width;
in vec4 v_data;
in vec2 v_uv;
flat in uint v_kind;
in vec2 v_pos;
flat in vec4 v_clip;

out vec4 frag;

const uint KIND_RECT = 0u;
const uint KIND_GLYPH = 1u;
const uint KIND_FILLET = 2u;
const uint KIND_IMAGE = 3u;

// Signed distance to a box with one radius per corner; `r` is top-left,
// top-right, bottom-right, bottom-left, and y grows downward.
float sd_round_box(vec2 p, vec2 half_size, vec4 r) {
    vec2 side = p.x > 0.0 ? r.yz : r.xw; // (top, bottom) on this side
    float radius = p.y > 0.0 ? side.y : side.x;
    radius = min(radius, min(half_size.x, half_size.y));
    vec2 q = abs(p) - half_size + radius;
    return length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - radius;
}

// The quad's premultiplied color at this pixel, before clipping.
vec4 shade() {
    if (v_kind == KIND_GLYPH) {
        return v_color * texture(u_atlas, v_data.xy).r; // premultiplied
    }
    if (v_kind == KIND_FILLET) {
        // Outward direction of the filled corner; the hollow circle is
        // centred on the opposite corner, radius the shorter side.
        uint c = uint(v_data.x + 0.5);
        vec2 dir = vec2(c == 1u || c == 2u ? 1.0 : -1.0, c >= 2u ? 1.0 : -1.0);
        float r = 2.0 * min(v_half.x, v_half.y);
        float d = r - length(v_local + dir * v_half);
        return v_color * clamp(0.5 - d, 0.0, 1.0);
    }

    float d = sd_round_box(v_local, v_half, v_data);
    // 1px wide edge ramp centered on the boundary.
    float coverage = clamp(0.5 - d, 0.0, 1.0);

    if (v_kind == KIND_IMAGE) {
        // Premultiplied texels, faded by the opacity in `v_color`.
        return texture(u_image, v_uv) * v_color * coverage;
    }

    vec4 color = v_color;
    if (v_border_width > 0.0) {
        float inner = clamp(0.5 - (d + v_border_width), 0.0, 1.0);
        color = mix(v_border_color, v_color, inner);
    }
    return color * coverage; // premultiplied
}

void main() {
    // A clipping ancestor hides what lies outside it. Its edges are on
    // whole pixels, so a hard test at the pixel centre is exact.
    bool clipped = v_clip.z > v_clip.x
        && (any(lessThan(v_pos, v_clip.xy)) || any(greaterThanEqual(v_pos, v_clip.zw)));
    frag = clipped ? vec4(0.0) : shade();
}
";

struct AtlasTexture {
    id: GLuint,
    size: u32,
}

/// GL objects for drawing quads. Lives in the shared context.
pub(crate) struct QuadRenderer {
    program: GLuint,
    vao: GLuint,
    vbo: GLuint,
    u_viewport: GLint,
    /// Bytes allocated in `vbo`.
    capacity: usize,
    atlas: Option<AtlasTexture>,
    /// Image textures, by image id.
    textures: HashMap<u32, GLuint>,
    /// 1x1 transparent texture, bound for an image whose pixels are gone,
    /// so it draws nothing instead of whatever texture was bound before.
    /// Made on first need.
    fallback: Option<GLuint>,
    /// Scratch for freed image ids.
    freed: Vec<u32>,
}

/// Texture unit of the glyph atlas.
const ATLAS_UNIT: GLenum = gl::TEXTURE0;
/// Texture unit of the image being drawn.
const IMAGE_UNIT: GLenum = gl::TEXTURE1;

/// Points the instance attributes at the quad `first` of the bound buffer.
/// GLES 3.0 has no base instance, so a draw starting mid-list moves these.
///
/// # Safety
///
/// A context is current and the quad VAO and VBO are bound.
unsafe fn point_attributes(gl: &Gles2, first: usize) {
    let stride = size_of::<Quad>();
    let base = first * stride;
    let at = |offset: usize| (base + offset) as *const std::ffi::c_void;
    let stride = stride as GLsizei;
    // SAFETY: forwarded from the caller; offsets lie inside a Quad.
    unsafe {
        gl.VertexAttribPointer(0, 4, gl::FLOAT, gl::FALSE, stride, at(offset_of!(Quad, rect)));
        gl.VertexAttribPointer(1, 4, gl::FLOAT, gl::FALSE, stride, at(offset_of!(Quad, color)));
        gl.VertexAttribPointer(
            2,
            4,
            gl::FLOAT,
            gl::FALSE,
            stride,
            at(offset_of!(Quad, border_color)),
        );
        gl.VertexAttribPointer(
            3,
            1,
            gl::FLOAT,
            gl::FALSE,
            stride,
            at(offset_of!(Quad, border_width)),
        );
        gl.VertexAttribPointer(4, 4, gl::FLOAT, gl::FALSE, stride, at(offset_of!(Quad, data)));
        // An integer attribute: compared exactly in the shaders.
        gl.VertexAttribIPointer(5, 1, gl::UNSIGNED_INT, stride, at(offset_of!(Quad, kind)));
        gl.VertexAttribPointer(6, 4, gl::FLOAT, gl::FALSE, stride, at(offset_of!(Quad, clip)));
    }
}

impl QuadRenderer {
    /// Needs a current context.
    pub(crate) fn new(gl: &Gles2) -> Result<Self, GfxError> {
        // SAFETY: a context is current; every call gets valid arguments and
        // objects are checked before use.
        unsafe {
            let vs = compile(gl, gl::VERTEX_SHADER, VERTEX)?;
            let fs = match compile(gl, gl::FRAGMENT_SHADER, FRAGMENT) {
                Ok(fs) => fs,
                Err(e) => {
                    gl.DeleteShader(vs);
                    return Err(e);
                }
            };
            let program = link(gl, vs, fs);
            gl.DeleteShader(vs);
            gl.DeleteShader(fs);
            let program = program?;

            let uniform = |name: &str| {
                let name = CString::new(name).expect("no interior nul");
                gl.GetUniformLocation(program, name.as_ptr())
            };
            let u_viewport = uniform("u_viewport");
            gl.UseProgram(program);
            gl.Uniform1i(uniform("u_atlas"), (ATLAS_UNIT - gl::TEXTURE0) as GLint);
            gl.Uniform1i(uniform("u_image"), (IMAGE_UNIT - gl::TEXTURE0) as GLint);

            let mut vao = 0;
            let mut vbo = 0;
            gl.GenVertexArrays(1, &mut vao);
            gl.GenBuffers(1, &mut vbo);
            gl.BindVertexArray(vao);
            gl.BindBuffer(gl::ARRAY_BUFFER, vbo);
            for index in 0..7 {
                gl.EnableVertexAttribArray(index);
                gl.VertexAttribDivisor(index, 1);
            }
            point_attributes(gl, 0);

            gl.BindVertexArray(0);
            gl.BindBuffer(gl::ARRAY_BUFFER, 0);

            tracing::debug!("quad renderer ready");
            Ok(Self {
                program,
                vao,
                vbo,
                u_viewport,
                capacity: 0,
                atlas: None,
                textures: HashMap::new(),
                fallback: None,
                freed: Vec::new(),
            })
        }
    }

    /// Uploads the atlas's dirty region, creating (or recreating, if the size
    /// changed) the texture first.
    pub(crate) fn upload_atlas(&mut self, gl: &Gles2, upload: AtlasUpload<'_>) {
        let size = upload.size;
        let expected = (size as usize) * (size as usize);
        if upload.pixels.len() < expected {
            tracing::error!(len = upload.pixels.len(), expected, "atlas upload too small, skipped");
            return;
        }
        // SAFETY: a context is current; the sub-image lies inside the
        // `size x size` image, and ROW_LENGTH makes GL read rows of `size`.
        unsafe {
            gl.ActiveTexture(ATLAS_UNIT);
            if self.atlas.as_ref().is_none_or(|a| a.size != size) {
                let mut id = 0;
                gl.GenTextures(1, &mut id);
                gl.BindTexture(gl::TEXTURE_2D, id);
                gl.TexParameteri(gl::TEXTURE_2D, gl::TEXTURE_MIN_FILTER, gl::LINEAR as GLint);
                gl.TexParameteri(gl::TEXTURE_2D, gl::TEXTURE_MAG_FILTER, gl::LINEAR as GLint);
                gl.TexParameteri(gl::TEXTURE_2D, gl::TEXTURE_WRAP_S, gl::CLAMP_TO_EDGE as GLint);
                gl.TexParameteri(gl::TEXTURE_2D, gl::TEXTURE_WRAP_T, gl::CLAMP_TO_EDGE as GLint);
                gl.PixelStorei(gl::UNPACK_ALIGNMENT, 1);
                // A new texture gets the whole image, not just the dirty part.
                gl.TexImage2D(
                    gl::TEXTURE_2D,
                    0,
                    gl::R8 as GLint,
                    size as GLsizei,
                    size as GLsizei,
                    0,
                    gl::RED,
                    gl::UNSIGNED_BYTE,
                    upload.pixels.as_ptr().cast(),
                );
                if let Some(old) = self.atlas.replace(AtlasTexture { id, size }) {
                    gl.DeleteTextures(1, &old.id);
                }
                tracing::debug!(size, "glyph atlas texture created");
                return;
            }

            let Some(atlas) = &self.atlas else { return };
            let r = clamp_rect(upload.dirty, size);
            if r.width == 0 || r.height == 0 {
                return;
            }
            gl.BindTexture(gl::TEXTURE_2D, atlas.id);
            gl.PixelStorei(gl::UNPACK_ALIGNMENT, 1);
            gl.PixelStorei(gl::UNPACK_ROW_LENGTH, size as GLint);
            let offset = r.y as usize * size as usize + r.x as usize;
            gl.TexSubImage2D(
                gl::TEXTURE_2D,
                0,
                r.x,
                r.y,
                r.width as GLsizei,
                r.height as GLsizei,
                gl::RED,
                gl::UNSIGNED_BYTE,
                upload.pixels[offset..].as_ptr().cast(),
            );
            gl.PixelStorei(gl::UNPACK_ROW_LENGTH, 0);
        }
    }

    /// Draws `quads` in order (later on top) into the current surface of
    /// `width x height` buffer pixels.
    pub(crate) fn draw(&mut self, gl: &Gles2, width: i32, height: i32, quads: &[Quad]) {
        self.free_textures(gl);
        if quads.is_empty() {
            return;
        }
        let bytes = std::mem::size_of_val(quads);
        // SAFETY: a context is current, objects were created in it, the
        // upload reads exactly `bytes` from `quads`, and every draw range
        // lies inside the uploaded quads.
        unsafe {
            gl.Viewport(0, 0, width, height);
            gl.UseProgram(self.program);
            gl.Uniform2f(self.u_viewport, width as f32, height as f32);
            gl.Enable(gl::BLEND);
            gl.BlendFunc(gl::ONE, gl::ONE_MINUS_SRC_ALPHA);
            if let Some(atlas) = &self.atlas {
                gl.ActiveTexture(ATLAS_UNIT);
                gl.BindTexture(gl::TEXTURE_2D, atlas.id);
            }

            gl.BindVertexArray(self.vao);
            gl.BindBuffer(gl::ARRAY_BUFFER, self.vbo);
            if bytes > self.capacity {
                // Grow with headroom so small additions do not reallocate.
                self.capacity = bytes.next_power_of_two();
            }
            // A fresh store every draw ("orphaning"): the driver need not
            // wait for the previous frame's draw to finish reading the old one.
            gl.BufferData(
                gl::ARRAY_BUFFER,
                self.capacity as GLsizeiptr,
                ptr::null(),
                gl::STREAM_DRAW,
            );
            gl.BufferSubData(gl::ARRAY_BUFFER, 0, bytes as GLsizeiptr, quads.as_ptr().cast());

            // One draw per run of quads that needs at most one image
            // texture: usually the whole list.
            let mut start = 0;
            let mut bound: Option<GLuint> = None;
            for (i, quad) in quads.iter().enumerate() {
                let Some(id) = quad.image_id() else { continue };
                let texture = self.texture(gl, id);
                if bound.is_some_and(|b| b != texture) {
                    self.draw_range(gl, start, i, bound);
                    start = i;
                }
                bound = Some(texture);
            }
            self.draw_range(gl, start, quads.len(), bound);
            if start != 0 {
                point_attributes(gl, 0);
            }
            gl.ActiveTexture(ATLAS_UNIT);
            gl.BindVertexArray(0);
        }
    }

    /// Draws quads `start..end` of the uploaded list with `texture` bound
    /// for images. `None`: the range has no images.
    ///
    /// # Safety
    ///
    /// Inside [`QuadRenderer::draw`], after the upload; `end` is at most the
    /// number of quads uploaded.
    unsafe fn draw_range(&self, gl: &Gles2, start: usize, end: usize, texture: Option<GLuint>) {
        // SAFETY: forwarded from the caller.
        unsafe {
            if let Some(texture) = texture {
                gl.ActiveTexture(IMAGE_UNIT);
                gl.BindTexture(gl::TEXTURE_2D, texture);
            }
            point_attributes(gl, start);
            gl.DrawArraysInstanced(gl::TRIANGLE_STRIP, 0, 4, (end - start) as GLsizei);
        }
    }

    /// The texture of image `id`, uploading its pixels on first use. The
    /// transparent fallback if the pixels are gone.
    fn texture(&mut self, gl: &Gles2, id: u32) -> GLuint {
        if let Some(&texture) = self.textures.get(&id) {
            return texture;
        }
        let Some(pixels) = shellous_image::upload::take(id) else {
            tracing::warn!(id, "image has no pixels to upload");
            return self.fallback(gl);
        };
        let (Ok(w), Ok(h)) =
            (GLsizei::try_from(pixels.size.width), GLsizei::try_from(pixels.size.height))
        else {
            return self.fallback(gl);
        };
        // SAFETY: a context is current; `pixels` holds `w * h` RGBA texels
        // (checked when the image was made), rows tightly packed.
        let texture = unsafe { create_rgba_texture(gl, w, h, &pixels.data) };
        tracing::debug!(id, width = w, height = h, "image texture uploaded");
        // `pixels` drops here: the image lives on the GPU only.
        self.textures.insert(id, texture);
        texture
    }

    /// The 1x1 transparent texture, made on first use.
    fn fallback(&mut self, gl: &Gles2) -> GLuint {
        // SAFETY: a context is current; 4 bytes are one RGBA texel.
        *self.fallback.get_or_insert_with(|| unsafe { create_rgba_texture(gl, 1, 1, &[0; 4]) })
    }

    /// Deletes the textures of images dropped since the last call.
    pub(crate) fn free_textures(&mut self, gl: &Gles2) {
        shellous_image::upload::take_freed(&mut self.freed);
        for id in self.freed.drain(..) {
            if let Some(texture) = self.textures.remove(&id) {
                // SAFETY: a context is current and the texture was made in it.
                unsafe { gl.DeleteTextures(1, &texture) };
                tracing::debug!(id, "image texture freed");
            }
        }
    }
}

/// A `w x h` RGBA8 texture holding `pixels` (premultiplied, rows tightly
/// packed), linear filtering, clamped edges. Left bound on [`IMAGE_UNIT`].
///
/// # Safety
///
/// A context is current and `pixels` holds at least `4 * w * h` bytes.
unsafe fn create_rgba_texture(gl: &Gles2, w: GLsizei, h: GLsizei, pixels: &[u8]) -> GLuint {
    let mut texture = 0;
    // SAFETY: forwarded from the caller.
    unsafe {
        gl.ActiveTexture(IMAGE_UNIT);
        gl.GenTextures(1, &mut texture);
        gl.BindTexture(gl::TEXTURE_2D, texture);
        gl.TexParameteri(gl::TEXTURE_2D, gl::TEXTURE_MIN_FILTER, gl::LINEAR as GLint);
        gl.TexParameteri(gl::TEXTURE_2D, gl::TEXTURE_MAG_FILTER, gl::LINEAR as GLint);
        gl.TexParameteri(gl::TEXTURE_2D, gl::TEXTURE_WRAP_S, gl::CLAMP_TO_EDGE as GLint);
        gl.TexParameteri(gl::TEXTURE_2D, gl::TEXTURE_WRAP_T, gl::CLAMP_TO_EDGE as GLint);
        gl.PixelStorei(gl::UNPACK_ALIGNMENT, 4);
        gl.TexImage2D(
            gl::TEXTURE_2D,
            0,
            gl::RGBA8 as GLint,
            w,
            h,
            0,
            gl::RGBA,
            gl::UNSIGNED_BYTE,
            pixels.as_ptr().cast(),
        );
    }
    texture
}

/// `r` clipped to a `size x size` image.
fn clamp_rect(r: Rect, size: u32) -> Rect {
    let size = size as i32;
    let x0 = r.x.clamp(0, size);
    let y0 = r.y.clamp(0, size);
    let x1 = (r.x + r.width as i32).clamp(0, size);
    let y1 = (r.y + r.height as i32).clamp(0, size);
    Rect::new(x0, y0, (x1 - x0).max(0) as u32, (y1 - y0).max(0) as u32)
}

unsafe fn compile(gl: &Gles2, kind: GLenum, source: &str) -> Result<GLuint, GfxError> {
    // SAFETY: forwarded from the caller (current context).
    unsafe {
        let shader = gl.CreateShader(kind);
        let ptr = source.as_ptr().cast::<GLchar>();
        let len = source.len() as GLint;
        gl.ShaderSource(shader, 1, &ptr, &len);
        gl.CompileShader(shader);

        let mut ok = 0;
        gl.GetShaderiv(shader, gl::COMPILE_STATUS, &mut ok);
        if ok == 0 {
            let log = info_log(|len, written, buf| gl.GetShaderInfoLog(shader, len, written, buf));
            gl.DeleteShader(shader);
            return Err(GfxError::Shader(log));
        }
        Ok(shader)
    }
}

unsafe fn link(gl: &Gles2, vs: GLuint, fs: GLuint) -> Result<GLuint, GfxError> {
    // SAFETY: forwarded from the caller (current context).
    unsafe {
        let program = gl.CreateProgram();
        gl.AttachShader(program, vs);
        gl.AttachShader(program, fs);
        gl.LinkProgram(program);

        let mut ok = 0;
        gl.GetProgramiv(program, gl::LINK_STATUS, &mut ok);
        if ok == 0 {
            let log =
                info_log(|len, written, buf| gl.GetProgramInfoLog(program, len, written, buf));
            gl.DeleteProgram(program);
            return Err(GfxError::Shader(log));
        }
        Ok(program)
    }
}

fn info_log(get: impl FnOnce(GLsizei, *mut GLsizei, *mut GLchar)) -> String {
    let mut buf = vec![0u8; 1024];
    let mut written: GLsizei = 0;
    get(buf.len() as GLsizei, &mut written, buf.as_mut_ptr().cast());
    buf.truncate(usize::try_from(written).unwrap_or(0));
    String::from_utf8_lossy(&buf).into_owned()
}
