//! The GL objects that draw quads: program, instance buffer, atlas and
//! image textures.

use std::collections::HashMap;
use std::ffi::CString;
use std::mem::{offset_of, size_of};
use std::ptr;

use shellous_types::Rect;

use super::shader::{FRAGMENT, VERTEX};
use super::{AtlasUpload, Quad};
use crate::error::GfxError;
use crate::gl::{self, Gles2, types::*};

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
