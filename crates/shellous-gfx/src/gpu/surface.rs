//! EGL window surfaces, one per `wl_surface`.

use std::rc::Rc;

use khronos_egl as egl;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use shellous_types::Size;
use wayland_egl::WlEglSurface;

use super::Gpu;
use super::shared::EglShared;
use crate::error::{EglContext, GfxError};

impl Gpu {
    /// Creates a drawable for a Wayland surface, with `size` in buffer pixels.
    ///
    /// Vsync is disabled (`eglSwapInterval(0)`): `eglSwapBuffers` never blocks.
    /// Pace frames with `wl_surface.frame` callbacks instead.
    ///
    /// # Safety
    ///
    /// The `wl_surface` behind `window` must outlive the returned [`GpuSurface`].
    pub unsafe fn create_surface(
        &self,
        window: &impl HasWindowHandle,
        size: Size,
    ) -> Result<GpuSurface, GfxError> {
        let RawWindowHandle::Wayland(handle) = window.window_handle()?.as_raw() else {
            return Err(GfxError::UnsupportedPlatform);
        };
        let (w, h) = checked_size(size)?;
        let s = &self.shared;

        // SAFETY: the caller guarantees the wl_surface pointer is valid.
        let window = unsafe { WlEglSurface::new_from_raw(handle.surface.as_ptr().cast(), w, h) }
            .map_err(|_| GfxError::InvalidSize { width: size.width, height: size.height })?;

        // SAFETY: the native window is a wl_egl_window on the same Wayland display.
        let surface = unsafe {
            s.egl.create_window_surface(s.display, s.config, window.ptr().cast_mut(), None)
        }
        .call("eglCreateWindowSurface")?;

        let gpu_surface = GpuSurface { shared: Rc::clone(s), surface, window, size };
        s.make_current(surface)?;
        // Applies to the current draw surface.
        s.egl.swap_interval(s.display, 0).call("eglSwapInterval")?;

        tracing::debug!(?size, "GPU surface created");
        Ok(gpu_surface)
    }
}

/// An EGL window surface on one `wl_surface`. Dropping it frees the EGL
/// surface and the `wl_egl_window`; do this before destroying the `wl_surface`.
pub struct GpuSurface {
    pub(super) shared: Rc<EglShared>,
    pub(super) surface: egl::Surface,
    // Dropped after `surface` is destroyed in `Drop`, as EGL requires.
    pub(super) window: WlEglSurface,
    pub(super) size: Size,
}

impl GpuSurface {
    /// Buffer size in pixels.
    pub fn size(&self) -> Size {
        self.size
    }

    /// Resizes the buffer. Takes effect on the next [`Gpu::present`].
    pub fn resize(&mut self, size: Size) -> Result<(), GfxError> {
        if size == self.size {
            return Ok(());
        }
        let (w, h) = checked_size(size)?;
        self.window.resize(w, h, 0, 0);
        self.size = size;
        tracing::debug!(?size, "GPU surface resized");
        Ok(())
    }
}

impl Drop for GpuSurface {
    fn drop(&mut self) {
        let s = &self.shared;
        if s.current.get() == Some(self.surface) {
            // Unbind first, so a later surface reusing this pointer is not
            // mistaken for the current one.
            let _ = s.egl.make_current(s.display, None, None, Some(s.context));
            s.current.set(None);
        }
        if let Err(e) = s.egl.destroy_surface(s.display, self.surface) {
            tracing::warn!(error = %e, "eglDestroySurface failed");
        }
    }
}

pub(super) fn checked_size(size: Size) -> Result<(i32, i32), GfxError> {
    match (i32::try_from(size.width), i32::try_from(size.height)) {
        (Ok(w), Ok(h)) if w > 0 && h > 0 => Ok((w, h)),
        _ => Err(GfxError::InvalidSize { width: size.width, height: size.height }),
    }
}
