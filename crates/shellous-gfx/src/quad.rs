//! Instanced quads in one shader and one draw call:
//! - rounded rectangles with optional border: the fragment shader evaluates a
//!   signed distance to the rounded box, giving exact anti-aliased edges at
//!   any (fractional) scale without tessellation;
//! - glyphs: a coverage lookup in the glyph atlas texture.
//!
//! Both kinds share the instance format, so a display list mixing them draws
//! in order with one call and z-order comes for free.

use std::ffi::CString;
use std::mem::{offset_of, size_of};
use std::ptr;

use shellous_types::{Rect, Rgba};

use crate::error::GfxError;
use crate::gl::{self, Gles2, types::*};

const KIND_RECT: f32 = 0.0;
const KIND_GLYPH: f32 = 1.0;

/// One rounded rectangle or glyph, in buffer pixels (origin top-left).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Quad {
    /// x, y, width, height.
    pub rect: [f32; 4],
    /// Fill (or glyph color), premultiplied alpha.
    pub color: [f32; 4],
    /// Border, premultiplied alpha. Ignored when `border_width` is 0.
    pub border_color: [f32; 4],
    /// Corner radius, clamped to half the shorter side.
    pub radius: f32,
    /// Border thickness, drawn inside the rect.
    pub border_width: f32,
    /// Glyphs: atlas `u0, v0, u1, v1`.
    pub uv: [f32; 4],
    /// 0 = rounded rect, 1 = glyph.
    pub kind: f32,
}

impl Quad {
    /// A filled rect. `color` is straight alpha; it is premultiplied here.
    pub fn new(x: f32, y: f32, width: f32, height: f32, color: Rgba) -> Self {
        Self { rect: [x, y, width, height], color: premul(color), kind: KIND_RECT, ..Self::default() }
    }

    /// A glyph bitmap drawn from the atlas at `uv`, tinted with `color`.
    /// Place it on whole pixels, at the bitmap's size, for exact sampling.
    pub fn glyph(rect: [f32; 4], uv: [f32; 4], color: Rgba) -> Self {
        Self { rect, uv, color: premul(color), kind: KIND_GLYPH, ..Self::default() }
    }

    pub fn radius(mut self, radius: f32) -> Self {
        self.radius = radius;
        self
    }

    pub fn border(mut self, width: f32, color: Rgba) -> Self {
        self.border_width = width;
        self.border_color = premul(color);
        self
    }

    /// Multiplies fill and border by `opacity` (premultiplied, so all channels).
    pub fn with_opacity(mut self, opacity: f32) -> Self {
        self.color = self.color.map(|c| c * opacity);
        self.border_color = self.border_color.map(|c| c * opacity);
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
layout(location = 2) in vec4 a_border_color;
layout(location = 3) in vec2 a_params; // radius, border width
layout(location = 4) in vec4 a_uv;
layout(location = 5) in float a_kind;

uniform vec2 u_viewport;

out vec2 v_local;
out vec2 v_half;
out vec4 v_color;
out vec4 v_border_color;
out vec2 v_params;
out vec2 v_uv;
flat out float v_kind;

void main() {
    // Triangle strip corners: (0,0) (1,0) (0,1) (1,1).
    vec2 corner = vec2(float(gl_VertexID & 1), float(gl_VertexID >> 1));
    // Rects grow by 1px so the anti-aliased edge is not clipped; glyphs map
    // their bitmap 1:1.
    float grow = a_kind > 0.5 ? 0.0 : 1.0;
    vec2 pos = a_rect.xy - grow + corner * (a_rect.zw + 2.0 * grow);

    v_half = a_rect.zw * 0.5;
    v_local = pos - (a_rect.xy + v_half);
    v_color = a_color;
    v_border_color = a_border_color;
    v_params = a_params;
    v_uv = mix(a_uv.xy, a_uv.zw, corner);
    v_kind = a_kind;

    vec2 ndc = pos / u_viewport * 2.0 - 1.0;
    gl_Position = vec4(ndc.x, -ndc.y, 0.0, 1.0);
}
";

const FRAGMENT: &str = r"#version 300 es
precision mediump float;

uniform sampler2D u_atlas;

in vec2 v_local;
in vec2 v_half;
in vec4 v_color;
in vec4 v_border_color;
in vec2 v_params;
in vec2 v_uv;
flat in float v_kind;

out vec4 frag;

float sd_round_box(vec2 p, vec2 half_size, float r) {
    vec2 q = abs(p) - half_size + r;
    return length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - r;
}

void main() {
    if (v_kind > 0.5) {
        frag = v_color * texture(u_atlas, v_uv).r; // premultiplied
        return;
    }

    float r = min(v_params.x, min(v_half.x, v_half.y));
    float d = sd_round_box(v_local, v_half, r);
    // 1px wide edge ramp centered on the boundary.
    float coverage = clamp(0.5 - d, 0.0, 1.0);

    vec4 color = v_color;
    float border = v_params.y;
    if (border > 0.0) {
        float inner = clamp(0.5 - (d + border), 0.0, 1.0);
        color = mix(v_border_color, v_color, inner);
    }
    frag = color * coverage; // premultiplied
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
            gl.Uniform1i(uniform("u_atlas"), 0); // texture unit 0

            let mut vao = 0;
            let mut vbo = 0;
            gl.GenVertexArrays(1, &mut vao);
            gl.GenBuffers(1, &mut vbo);
            gl.BindVertexArray(vao);
            gl.BindBuffer(gl::ARRAY_BUFFER, vbo);

            let stride = size_of::<Quad>() as GLsizei;
            let attrib = |index: GLuint, components: GLint, offset: usize| {
                gl.EnableVertexAttribArray(index);
                gl.VertexAttribPointer(index, components, gl::FLOAT, gl::FALSE, stride, offset as *const _);
                gl.VertexAttribDivisor(index, 1);
            };
            attrib(0, 4, offset_of!(Quad, rect));
            attrib(1, 4, offset_of!(Quad, color));
            attrib(2, 4, offset_of!(Quad, border_color));
            attrib(3, 2, offset_of!(Quad, radius)); // radius, border_width are adjacent
            attrib(4, 4, offset_of!(Quad, uv));
            attrib(5, 1, offset_of!(Quad, kind));

            gl.BindVertexArray(0);
            gl.BindBuffer(gl::ARRAY_BUFFER, 0);

            tracing::debug!("quad renderer ready");
            Ok(Self { program, vao, vbo, u_viewport, capacity: 0, atlas: None })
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
        if quads.is_empty() {
            return;
        }
        let bytes = std::mem::size_of_val(quads);
        // SAFETY: a context is current, objects were created in it, and the
        // upload reads exactly `bytes` from `quads`.
        unsafe {
            gl.Viewport(0, 0, width, height);
            gl.UseProgram(self.program);
            gl.Uniform2f(self.u_viewport, width as f32, height as f32);
            gl.Enable(gl::BLEND);
            gl.BlendFunc(gl::ONE, gl::ONE_MINUS_SRC_ALPHA);
            if let Some(atlas) = &self.atlas {
                gl.ActiveTexture(gl::TEXTURE0);
                gl.BindTexture(gl::TEXTURE_2D, atlas.id);
            }

            gl.BindVertexArray(self.vao);
            gl.BindBuffer(gl::ARRAY_BUFFER, self.vbo);
            if bytes > self.capacity {
                // Grow with headroom so small additions do not reallocate.
                self.capacity = bytes.next_power_of_two();
                gl.BufferData(gl::ARRAY_BUFFER, self.capacity as GLsizeiptr, ptr::null(), gl::STREAM_DRAW);
            }
            gl.BufferSubData(gl::ARRAY_BUFFER, 0, bytes as GLsizeiptr, quads.as_ptr().cast());
            gl.DrawArraysInstanced(gl::TRIANGLE_STRIP, 0, 4, quads.len() as GLsizei);
            gl.BindVertexArray(0);
        }
    }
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
            let log = info_log(|len, written, buf| gl.GetProgramInfoLog(program, len, written, buf));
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
