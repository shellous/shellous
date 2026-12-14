//! Creating the EGL display and GLES 3.0 context.

use std::cell::{Cell, RefCell};
use std::ffi::{CStr, c_void};
use std::ptr;
use std::rc::Rc;

use khronos_egl as egl;
use raw_window_handle::{HasDisplayHandle, RawDisplayHandle};

use super::Gpu;
use super::shared::{
    CONFIG_ATTRIBS, CONTEXT_OPENGL_NO_ERROR_KHR, Egl, EglShared, PLATFORM_WAYLAND_KHR,
    SwapWithDamage, has_extension,
};
use crate::error::{EglContext, GfxError};
use crate::gl;

/// How [`Gpu::with_options`] sets up EGL.
#[derive(Debug, Clone, Default)]
pub struct GpuOptions {
    /// `dev_t` of the compositor's GPU (from `Wayland::main_device`). When
    /// set, only that GPU's EGL vendor library is loaded, which on hybrid
    /// laptops keeps the NVIDIA driver (~100 MB) out of an iGPU shell.
    pub main_device: Option<u64>,
    /// Load every installed EGL vendor even when `main_device` is known.
    pub load_all_vendors: bool,
}

impl Gpu {
    /// [`Gpu::with_options`] with default options (all EGL vendors loaded).
    ///
    /// # Safety
    ///
    /// See [`Gpu::with_options`].
    pub unsafe fn new(display: &impl HasDisplayHandle) -> Result<Self, GfxError> {
        // SAFETY: forwarded to the caller.
        unsafe { Self::with_options(display, GpuOptions::default()) }
    }

    /// Loads libEGL and creates a GLES 3.0 context on the Wayland display.
    ///
    /// # Safety
    ///
    /// The Wayland display behind `display` must outlive the `Gpu` and every
    /// [`GpuSurface`](super::GpuSurface) created from it. With `options.main_device` set, this
    /// may set an environment variable, so no other thread may be running.
    pub unsafe fn with_options(
        display: &impl HasDisplayHandle,
        options: GpuOptions,
    ) -> Result<Self, GfxError> {
        let RawDisplayHandle::Wayland(handle) = display.display_handle()?.as_raw() else {
            return Err(GfxError::UnsupportedPlatform);
        };

        if let (Some(device), false) = (options.main_device, options.load_all_vendors) {
            // SAFETY: the caller guarantees no other thread is running.
            unsafe { crate::vendor::restrict_to_device(device) };
        }

        // SAFETY: libEGL.so.1 is the standard EGL ABI.
        let egl = unsafe { Egl::load_required() }.map_err(|e| GfxError::LoadEgl(e.to_string()))?;

        // SAFETY: the caller guarantees the wl_display pointer is valid.
        let display = unsafe {
            egl.get_platform_display(
                PLATFORM_WAYLAND_KHR,
                handle.display.as_ptr(),
                &[egl::ATTRIB_NONE],
            )
        }
        .call("eglGetPlatformDisplay")?;

        let (major, minor) = egl.initialize(display).call("eglInitialize")?;

        let setup = || -> Result<(egl::Config, egl::Context), GfxError> {
            egl.bind_api(egl::OPENGL_ES_API).call("eglBindAPI")?;
            let config = egl
                .choose_first_config(display, &CONFIG_ATTRIBS)
                .call("eglChooseConfig")?
                .ok_or(GfxError::NoConfig)?;

            let mut attribs = vec![egl::CONTEXT_MAJOR_VERSION, 3, egl::CONTEXT_MINOR_VERSION, 0];
            // Release builds skip GL error checking in the driver: less CPU per call.
            let no_error = !cfg!(debug_assertions)
                && has_extension(&egl, display, "EGL_KHR_create_context_no_error");
            if no_error {
                attribs.extend([CONTEXT_OPENGL_NO_ERROR_KHR, egl::TRUE as egl::Int]);
            }
            attribs.push(egl::NONE);

            let context = match egl.create_context(display, config, None, &attribs) {
                Ok(c) => c,
                Err(e) if no_error => {
                    tracing::debug!(error = %e, "no-error context refused, retrying without");
                    let plain =
                        [egl::CONTEXT_MAJOR_VERSION, 3, egl::CONTEXT_MINOR_VERSION, 0, egl::NONE];
                    egl.create_context(display, config, None, &plain).call("eglCreateContext")?
                }
                Err(e) => return Err(e).call("eglCreateContext"),
            };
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

        let swap_with_damage = ["eglSwapBuffersWithDamageKHR", "eglSwapBuffersWithDamageEXT"]
            .into_iter()
            .zip(["EGL_KHR_swap_buffers_with_damage", "EGL_EXT_swap_buffers_with_damage"])
            .filter(|(_, ext)| has_extension(&egl, display, ext))
            .find_map(|(name, _)| egl.get_proc_address(name))
            // SAFETY: both extensions define this exact signature.
            .map(|f| unsafe { std::mem::transmute::<extern "system" fn(), SwapWithDamage>(f) });
        let buffer_age = has_extension(&egl, display, "EGL_EXT_buffer_age");

        let vendor = egl.query_string(Some(display), egl::VENDOR).map(CStr::to_string_lossy);
        tracing::debug!(
            egl_version = %format_args!("{major}.{minor}"),
            vendor = ?vendor.ok(),
            swap_with_damage = swap_with_damage.is_some(),
            buffer_age,
            "EGL initialized"
        );

        let shared = Rc::new(EglShared {
            egl,
            display,
            context,
            config,
            current: Cell::new(None),
            swap_with_damage,
            buffer_age,
        });
        let gpu = Self { shared, gl, quads: RefCell::new(None), damage_ints: RefCell::default() };
        gpu.log_renderer();
        Ok(gpu)
    }

    /// Logs the GL renderer, which shows which GPU is in use on hybrid systems.
    /// Needs a current context; uses `EGL_KHR_surfaceless_context` when available.
    fn log_renderer(&self) {
        let s = &self.shared;
        if !has_extension(&s.egl, s.display, "EGL_KHR_surfaceless_context")
            || s.egl.make_current(s.display, None, None, Some(s.context)).is_err()
        {
            return;
        }

        let get = |name| {
            // SAFETY: a context is current; GetString returns a static C string or null.
            let p = unsafe { self.gl.GetString(name) };
            (!p.is_null())
                .then(|| unsafe { CStr::from_ptr(p.cast()) }.to_string_lossy().into_owned())
        };
        tracing::info!(
            renderer = get(gl::RENDERER).as_deref().unwrap_or("?"),
            version = get(gl::VERSION).as_deref().unwrap_or("?"),
            "GPU ready"
        );
    }
}
