//! The GPU: one EGL display and GLES context, and the surfaces it draws.

mod setup; // creating the context
mod shared; // loading EGL, and the objects shared by the GPU and its surfaces
mod surface; // EGL window surfaces

use std::cell::RefCell;
use std::rc::Rc;

use khronos_egl as egl;
use shellous_types::{Rect, Rgba};

pub use setup::GpuOptions;
pub use surface::GpuSurface;

use crate::error::{EglContext, GfxError};
use crate::gl;
use crate::quad::{AtlasUpload, Quad, QuadRenderer};
use shared::{BUFFER_AGE_EXT, EglShared};
use surface::checked_size;

/// One EGL display and GLES 3.0 context, shared by all surfaces.
///
/// Single-threaded by design (`!Send`): all GL work happens on the event loop thread.
pub struct Gpu {
    shared: Rc<EglShared>,
    gl: gl::Gles2,
    /// Created on first use, when a context is current.
    quads: RefCell<Option<QuadRenderer>>,
    /// Scratch for `present_with_damage`, reused across frames.
    damage_ints: RefCell<Vec<egl::Int>>,
}

impl Gpu {
    /// Raw GLES 3.0 functions. Call [`Gpu::make_current`] first.
    pub fn gl(&self) -> &gl::Gles2 {
        &self.gl
    }

    /// Makes `surface` the draw target. Cheap when it already is.
    pub fn make_current(&self, surface: &GpuSurface) -> Result<(), GfxError> {
        self.shared.make_current(surface.surface)
    }

    /// Limits [`Gpu::clear`] and [`Gpu::draw_quads`] on `surface` to `rect`
    /// (buffer pixels, origin top-left), so a frame that changed a small
    /// part repaints only that. `None`: the whole surface again. The limit
    /// is context state, shared by every surface: lift it after drawing.
    pub fn set_scissor(&self, surface: &GpuSurface, rect: Option<Rect>) -> Result<(), GfxError> {
        self.make_current(surface)?;
        // SAFETY: the surface's context is current; the arguments are in range.
        unsafe {
            match rect {
                Some(r) => {
                    let height = i64::from(surface.size.height);
                    let y = height - i64::from(r.y) - i64::from(r.height);
                    let clamp = |v: i64| v.clamp(0, i64::from(i32::MAX)) as i32;
                    self.gl.Enable(gl::SCISSOR_TEST);
                    self.gl.Scissor(
                        clamp(r.x.into()),
                        clamp(y),
                        clamp(r.width.into()),
                        clamp(r.height.into()),
                    );
                }
                None => self.gl.Disable(gl::SCISSOR_TEST),
            }
        }
        Ok(())
    }

    /// Fills the whole surface (or the [scissor](Gpu::set_scissor)) with `color`.
    pub fn clear(&self, surface: &GpuSurface, color: Rgba) -> Result<(), GfxError> {
        self.make_current(surface)?;
        let (w, h) = checked_size(surface.size)?;
        let c = color.premultiplied();
        // SAFETY: the surface's context is current and the arguments are in range.
        unsafe {
            self.gl.Viewport(0, 0, w, h);
            self.gl.ClearColor(c.r, c.g, c.b, c.a);
            self.gl.Clear(gl::COLOR_BUFFER_BIT);
        }
        Ok(())
    }

    /// Draws rounded rectangles over the current contents, in order (later
    /// on top), in one draw call. Coordinates are buffer pixels.
    ///
    /// `atlas` carries new glyph pixels for [`Quad::glyph`] quads; only its
    /// dirty region is uploaded. The atlas texture is shared by all surfaces.
    ///
    /// [`Quad::image`] quads upload their image's pixels on first draw; one
    /// texture serves every surface. Once the last handle to the image
    /// dropped, its texture is freed by the next draw or
    /// [`Gpu::free_dropped_images`].
    pub fn draw_quads(
        &self,
        surface: &GpuSurface,
        quads: &[Quad],
        atlas: Option<AtlasUpload<'_>>,
    ) -> Result<(), GfxError> {
        if quads.is_empty() && atlas.is_none() {
            return Ok(());
        }
        self.make_current(surface)?;
        let (w, h) = checked_size(surface.size)?;
        let mut renderer = self.quads.borrow_mut();
        if renderer.is_none() {
            *renderer = Some(QuadRenderer::new(&self.gl)?);
        }
        if let Some(renderer) = renderer.as_mut() {
            if let Some(atlas) = atlas {
                renderer.upload_atlas(&self.gl, atlas);
            }
            renderer.draw(&self.gl, w, h, quads);
        }
        Ok(())
    }

    /// Frees the textures of images whose last handle dropped, without
    /// drawing. `surface` is any live surface: it only makes the shared
    /// context current. Call it when nothing is about to draw, e.g. after a
    /// popup showing images closed.
    pub fn free_dropped_images(&self, surface: &GpuSurface) -> Result<(), GfxError> {
        let mut renderer = self.quads.borrow_mut();
        // No renderer: nothing was ever uploaded.
        let Some(renderer) = renderer.as_mut() else { return Ok(()) };
        self.make_current(surface)?;
        renderer.free_textures(&self.gl);
        Ok(())
    }

    /// How many frames old the back buffer's contents are: 0 means unknown
    /// (redraw everything), 1 means it holds the last frame, and so on.
    /// Always 0 without `EGL_EXT_buffer_age`.
    pub fn buffer_age(&self, surface: &GpuSurface) -> Result<u32, GfxError> {
        if !self.shared.buffer_age {
            return Ok(0);
        }
        self.make_current(surface)?;
        let s = &self.shared;
        let age = s
            .egl
            .query_surface(s.display, surface.surface, BUFFER_AGE_EXT)
            .call("eglQuerySurface")?;
        Ok(u32::try_from(age).unwrap_or(0))
    }

    /// Presents the frame: attaches the buffer, damages and commits the
    /// `wl_surface`. Request a frame callback before calling this, so the
    /// request goes out with the same commit.
    pub fn present(&self, surface: &GpuSurface) -> Result<(), GfxError> {
        self.make_current(surface)?;
        self.shared.egl.swap_buffers(self.shared.display, surface.surface).call("eglSwapBuffers")
    }

    /// Like [`Gpu::present`], but tells the compositor only `damage` changed
    /// (buffer pixels, origin top-left), so it recomposites less. Falls back
    /// to full damage without `EGL_KHR/EXT_swap_buffers_with_damage`, or when
    /// `damage` is empty.
    pub fn present_with_damage(
        &self,
        surface: &GpuSurface,
        damage: &[Rect],
    ) -> Result<(), GfxError> {
        let Some(swap) = self.shared.swap_with_damage.filter(|_| !damage.is_empty()) else {
            return self.present(surface);
        };
        self.make_current(surface)?;
        let height = i64::from(surface.size.height);
        // EGL rects are x, y, w, h with the origin at the bottom-left.
        let clamp = |v: i64| v.clamp(0, i64::from(i32::MAX)) as egl::Int;
        // Reused across frames: presenting allocates nothing.
        let mut rects = self.damage_ints.borrow_mut();
        rects.clear();
        rects.extend(damage.iter().flat_map(|r| {
            let y = height - i64::from(r.y) - i64::from(r.height);
            [clamp(r.x.into()), clamp(y), clamp(r.width.into()), clamp(r.height.into())]
        }));
        let s = &self.shared;
        // SAFETY: display and surface are live; `rects` holds 4 ints per rect.
        let ok = unsafe {
            swap(
                s.display.as_ptr(),
                surface.surface.as_ptr(),
                rects.as_ptr(),
                (rects.len() / 4) as egl::Int,
            )
        };
        if ok == egl::TRUE {
            Ok(())
        } else {
            let source = s.egl.get_error().unwrap_or(egl::Error::BadSurface);
            Err(GfxError::Egl { call: "eglSwapBuffersWithDamage", source })
        }
    }
}
