use std::cell::Cell;
use std::ffi::{CStr, c_void};
use std::ptr;
use std::rc::Rc;

use khronos_egl as egl;
use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
use shellous_types::{Rgba, Size};
use wayland_egl::WlEglSurface;

use crate::error::{EglContext, GfxError};
use crate::gl;

type Egl = egl::DynamicInstance<egl::EGL1_5>;

/// `EGL_PLATFORM_WAYLAND_KHR`, not exported by khronos-egl.
const PLATFORM_WAYLAND_KHR: egl::Enum = 0x31D8;

const CONFIG_ATTRIBS: [egl::Int; 13] = [
    egl::RED_SIZE, 8,
    egl::GREEN_SIZE, 8,
    egl::BLUE_SIZE, 8,
    egl::ALPHA_SIZE, 8, // translucent surfaces (compositor blur, rounded corners)
    egl::SURFACE_TYPE, egl::WINDOW_BIT,
    egl::RENDERABLE_TYPE, egl::OPENGL_ES3_BIT,
    egl::NONE,
];

const CONTEXT_ATTRIBS: [egl::Int; 5] = [
    egl::CONTEXT_MAJOR_VERSION, 3,
    egl::CONTEXT_MINOR_VERSION, 0,
    egl::NONE,
];

/// EGL objects shared by the [`Gpu`] and every [`GpuSurface`]. Torn down
/// when the last of them is dropped, so drop order between them is free.
struct EglShared {
    egl: Egl,
    display: egl::Display,
    context: egl::Context,
    config: egl::Config,
    /// The EGLSurface bound as draw surface, to skip redundant `eglMakeCurrent`.
    current: Cell<Option<egl::Surface>>,
}

impl EglShared {
    fn make_current(&self, surface: egl::Surface) -> Result<(), GfxError> {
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

/// One EGL display and GLES 3.0 context, shared by all surfaces.
///
/// Single-threaded by design (`!Send`): all GL work happens on the event loop thread.
pub struct Gpu {
    shared: Rc<EglShared>,
    gl: gl::Gles2,
}

impl Gpu {
    /// Loads libEGL and creates a GLES 3.0 context on the Wayland display.
    ///
    /// # Safety
    ///
    /// The Wayland display behind `display` must outlive the `Gpu` and every
    /// [`GpuSurface`] created from it.
    pub unsafe fn new(display: &impl HasDisplayHandle) -> Result<Self, GfxError> {
        let RawDisplayHandle::Wayland(handle) = display.display_handle()?.as_raw() else {
            return Err(GfxError::UnsupportedPlatform);
        };

        // SAFETY: libEGL.so.1 is the standard EGL ABI.
        let egl = unsafe { Egl::load_required() }.map_err(|e| GfxError::LoadEgl(e.to_string()))?;

        // SAFETY: the caller guarantees the wl_display pointer is valid.
        let display = unsafe {
            egl.get_platform_display(PLATFORM_WAYLAND_KHR, handle.display.as_ptr(), &[egl::ATTRIB_NONE])
        }
        .call("eglGetPlatformDisplay")?;

        let (major, minor) = egl.initialize(display).call("eglInitialize")?;

        let setup = || -> Result<(egl::Config, egl::Context), GfxError> {
            egl.bind_api(egl::OPENGL_ES_API).call("eglBindAPI")?;
            let config = egl
                .choose_first_config(display, &CONFIG_ATTRIBS)
                .call("eglChooseConfig")?
                .ok_or(GfxError::NoConfig)?;
            let context = egl
                .create_context(display, config, None, &CONTEXT_ATTRIBS)
                .call("eglCreateContext")?;
            Ok((config, context))
        };
        let (config, context) = match setup() {
            Ok(v) => v,
            Err(e) => {
                let _ = egl.terminate(display);
                return Err(e);
            }
        };

        let gl = gl::Gles2::load_with(|name| {
            egl.get_proc_address(name).map_or(ptr::null(), |f| f as *const c_void)
        });

        let vendor = egl.query_string(Some(display), egl::VENDOR).map(CStr::to_string_lossy);
        tracing::debug!(egl_version = %format_args!("{major}.{minor}"), vendor = ?vendor.ok(), "EGL initialized");

        let shared = Rc::new(EglShared { egl, display, context, config, current: Cell::new(None) });
        let gpu = Self { shared, gl };
        gpu.log_renderer();
        Ok(gpu)
    }

    /// Logs the GL renderer, which shows which GPU is in use on hybrid systems.
    /// Needs a current context; uses `EGL_KHR_surfaceless_context` when available.
    fn log_renderer(&self) {
        let s = &self.shared;
        let surfaceless = s
            .egl
            .query_string(Some(s.display), egl::EXTENSIONS)
            .is_ok_and(|ext| ext.to_bytes().split(|b| *b == b' ').any(|e| e == b"EGL_KHR_surfaceless_context"));
        if !surfaceless || s.egl.make_current(s.display, None, None, Some(s.context)).is_err() {
            return;
        }

        let get = |name| {
            // SAFETY: a context is current; GetString returns a static C string or null.
            let p = unsafe { self.gl.GetString(name) };
            (!p.is_null()).then(|| unsafe { CStr::from_ptr(p.cast()) }.to_string_lossy().into_owned())
        };
        tracing::info!(
            renderer = get(gl::RENDERER).as_deref().unwrap_or("?"),
            version = get(gl::VERSION).as_deref().unwrap_or("?"),
            "GPU ready"
        );
    }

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

    /// Raw GLES 3.0 functions. Call [`Gpu::make_current`] first.
    pub fn gl(&self) -> &gl::Gles2 {
        &self.gl
    }

    /// Makes `surface` the draw target. Cheap when it already is.
    pub fn make_current(&self, surface: &GpuSurface) -> Result<(), GfxError> {
        self.shared.make_current(surface.surface)
    }

    /// Fills the whole surface with `color`.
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

    /// Presents the frame: attaches the buffer, damages and commits the
    /// `wl_surface`. Request a frame callback before calling this, so the
    /// request goes out with the same commit.
    pub fn present(&self, surface: &GpuSurface) -> Result<(), GfxError> {
        self.make_current(surface)?;
        self.shared
            .egl
            .swap_buffers(self.shared.display, surface.surface)
            .call("eglSwapBuffers")
    }
}

/// An EGL window surface on one `wl_surface`. Dropping it frees the EGL
/// surface and the `wl_egl_window`; do this before destroying the `wl_surface`.
pub struct GpuSurface {
    shared: Rc<EglShared>,
    surface: egl::Surface,
    // Dropped after `surface` is destroyed in `Drop`, as EGL requires.
    window: WlEglSurface,
    size: Size,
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

fn checked_size(size: Size) -> Result<(i32, i32), GfxError> {
    match (i32::try_from(size.width), i32::try_from(size.height)) {
        (Ok(w), Ok(h)) if w > 0 && h > 0 => Ok((w, h)),
        _ => Err(GfxError::InvalidSize { width: size.width, height: size.height }),
    }
}
