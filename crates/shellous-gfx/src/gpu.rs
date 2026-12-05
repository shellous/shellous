use std::cell::{Cell, RefCell};
use std::ffi::{CStr, c_void};
use std::ptr;
use std::rc::Rc;

use khronos_egl as egl;
use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
use shellous_types::{Rect, Rgba, Size};
use wayland_egl::WlEglSurface;

use crate::error::{EglContext, GfxError};
use crate::gl;
use crate::quad::{AtlasUpload, Quad, QuadRenderer};

type Egl = egl::DynamicInstance<egl::EGL1_5>;

/// `EGL_PLATFORM_WAYLAND_KHR`, not exported by khronos-egl.
const PLATFORM_WAYLAND_KHR: egl::Enum = 0x31D8;
/// `EGL_CONTEXT_OPENGL_NO_ERROR_KHR` (`EGL_KHR_create_context_no_error`).
const CONTEXT_OPENGL_NO_ERROR_KHR: egl::Int = 0x31B3;
/// `EGL_BUFFER_AGE_EXT` (`EGL_EXT_buffer_age`).
const BUFFER_AGE_EXT: egl::Int = 0x313D;

/// `eglSwapBuffersWithDamageKHR` / `EXT`: same signature.
type SwapWithDamage = unsafe extern "system" fn(
    egl::EGLDisplay,
    egl::EGLSurface,
    *const egl::Int,
    egl::Int,
) -> egl::Boolean;

#[rustfmt::skip]
const CONFIG_ATTRIBS: [egl::Int; 13] = [
    egl::RED_SIZE, 8,
    egl::GREEN_SIZE, 8,
    egl::BLUE_SIZE, 8,
    egl::ALPHA_SIZE, 8, // translucent surfaces (compositor blur, rounded corners)
    egl::SURFACE_TYPE, egl::WINDOW_BIT,
    egl::RENDERABLE_TYPE, egl::OPENGL_ES3_BIT,
    egl::NONE,
];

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

/// EGL objects shared by the [`Gpu`] and every [`GpuSurface`]. Torn down
/// when the last of them is dropped, so drop order between them is free.
struct EglShared {
    egl: Egl,
    display: egl::Display,
    context: egl::Context,
    config: egl::Config,
    /// The EGLSurface bound as draw surface, to skip redundant `eglMakeCurrent`.
    current: Cell<Option<egl::Surface>>,
    swap_with_damage: Option<SwapWithDamage>,
    buffer_age: bool,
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

fn has_extension(egl: &Egl, display: egl::Display, name: &str) -> bool {
    egl.query_string(Some(display), egl::EXTENSIONS)
        .is_ok_and(|ext| ext.to_bytes().split(|b| *b == b' ').any(|e| e == name.as_bytes()))
}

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
    /// [`GpuSurface`] created from it. With `options.main_device` set, this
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
