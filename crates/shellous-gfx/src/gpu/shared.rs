//! Loading EGL, and the EGL objects shared by the GPU and its surfaces.

use std::cell::Cell;

use khronos_egl as egl;

use crate::error::{EglContext, GfxError};

pub(super) type Egl = egl::DynamicInstance<egl::EGL1_5>;

/// `EGL_PLATFORM_WAYLAND_KHR`, not exported by khronos-egl.
pub(super) const PLATFORM_WAYLAND_KHR: egl::Enum = 0x31D8;
/// `EGL_CONTEXT_OPENGL_NO_ERROR_KHR` (`EGL_KHR_create_context_no_error`).
pub(super) const CONTEXT_OPENGL_NO_ERROR_KHR: egl::Int = 0x31B3;
/// `EGL_BUFFER_AGE_EXT` (`EGL_EXT_buffer_age`).
pub(super) const BUFFER_AGE_EXT: egl::Int = 0x313D;

/// `eglSwapBuffersWithDamageKHR` / `EXT`: same signature.
pub(super) type SwapWithDamage = unsafe extern "system" fn(
    egl::EGLDisplay,
    egl::EGLSurface,
    *const egl::Int,
    egl::Int,
) -> egl::Boolean;

#[rustfmt::skip]
pub(super) const CONFIG_ATTRIBS: [egl::Int; 13] = [
    egl::RED_SIZE, 8,
    egl::GREEN_SIZE, 8,
    egl::BLUE_SIZE, 8,
    egl::ALPHA_SIZE, 8, // translucent surfaces (compositor blur, rounded corners)
    egl::SURFACE_TYPE, egl::WINDOW_BIT,
    egl::RENDERABLE_TYPE, egl::OPENGL_ES3_BIT,
    egl::NONE,
];

/// EGL objects shared by the [`Gpu`](super::Gpu) and every [`GpuSurface`](super::GpuSurface). Torn down
/// when the last of them is dropped, so drop order between them is free.
pub(super) struct EglShared {
    pub(super) egl: Egl,
    pub(super) display: egl::Display,
    pub(super) context: egl::Context,
    pub(super) config: egl::Config,
    /// The EGLSurface bound as draw surface, to skip redundant `eglMakeCurrent`.
    pub(super) current: Cell<Option<egl::Surface>>,
    pub(super) swap_with_damage: Option<SwapWithDamage>,
    pub(super) buffer_age: bool,
}

impl EglShared {
    pub(super) fn make_current(&self, surface: egl::Surface) -> Result<(), GfxError> {
        if self.current.get() == Some(surface) {
            return Ok(());
        }
        self.egl
            .make_current(self.display, Some(surface), Some(surface), Some(self.context))
            .call("eglMakeCurrent")?;
        self.current.set(Some(surface));
        Ok(())
    }
}

impl Drop for EglShared {
    fn drop(&mut self) {
        // Teardown errors are not actionable, so they are only logged.
        if let Err(e) = self.egl.make_current(self.display, None, None, None) {
            tracing::debug!(error = %e, "eglMakeCurrent(none) failed during teardown");
        }
        if let Err(e) = self.egl.destroy_context(self.display, self.context) {
            tracing::debug!(error = %e, "eglDestroyContext failed during teardown");
        }
        if let Err(e) = self.egl.terminate(self.display) {
            tracing::debug!(error = %e, "eglTerminate failed during teardown");
        }
    }
}

pub(super) fn has_extension(egl: &Egl, display: egl::Display, name: &str) -> bool {
    egl.query_string(Some(display), egl::EXTENSIONS)
        .is_ok_and(|ext| ext.to_bytes().split(|b| *b == b' ').any(|e| e == name.as_bytes()))
}
