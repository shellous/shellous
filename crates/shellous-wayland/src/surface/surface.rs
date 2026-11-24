use shellous_types::Size;
use wayland_client::protocol::wl_surface::WlSurface;

use super::{Configure, extensions::Extensions};
use crate::{SurfaceState, surface::SurfaceRole};

const FRACTIONAL_SCALE_DENOM: f64 = 120.0;

pub struct Surface {
    surface_proxy: WlSurface,
    role: SurfaceRole,
    extensions: Extensions,
    state: SurfaceState,
    size: Size,
    preferred_scale: f64,
    frame_pending: bool,
}

impl Surface {
    pub(crate) fn new(surface_proxy: WlSurface) -> Self {
        Self {
            surface_proxy,
            role: SurfaceRole::Unassigned,
            extensions: Extensions::default(),
            state: SurfaceState::default(),
            size: Size::new(0, 0),
            preferred_scale: 1.0,
            frame_pending: false,
        }
    }

    pub(crate) fn set_extensions(&mut self, extensions: Extensions) {
        self.extensions = extensions;
    }

    pub(crate) fn assign_role(&mut self, role: SurfaceRole) {
        self.state = role.initial_state();
        self.role = role;
    }

    pub(crate) fn role_mut(&mut self) -> &mut SurfaceRole {
        &mut self.role
    }

    /// Applies the generic part of a configure and returns the resulting size.
    ///
    /// The viewport destination is set to the logical size, so the renderer
    /// can attach a buffer of `size * scale` for any (fractional) scale.
    pub(crate) fn apply_configure(&mut self, c: Configure) -> Size {
        if let Some(w) = c.width  { self.size.width  = w; }
        if let Some(h) = c.height { self.size.height = h; }
        self.extensions.set_destination(self.size);
        self.state = SurfaceState::Configured;
        self.size
    }

    pub(crate) fn mark_closed(&mut self) {
        self.state = SurfaceState::Closed;
    }

    pub fn state(&self) -> &SurfaceState {
        &self.state
    }

    /// Logical size from the last configure.
    pub fn size(&self) -> Size {
        self.size
    }

    /// Buffer pixels per logical pixel.
    pub fn preferred_scale(&self) -> f64 {
        self.preferred_scale
    }

    /// Buffer size to render at: `size * scale`, rounded.
    pub fn buffer_size(&self) -> Size {
        let scale = |v: u32| (f64::from(v) * self.preferred_scale).round() as u32;
        Size::new(scale(self.size.width), scale(self.size.height))
    }

    /// True while a frame callback is requested and not yet done.
    pub fn frame_pending(&self) -> bool {
        self.frame_pending
    }

    pub(crate) fn set_frame_pending(&mut self, pending: bool) {
        self.frame_pending = pending;
    }

    /// Sets the scale from `wp_fractional_scale_v1` (120ths). Returns true if it changed.
    pub(crate) fn set_fractional_scale(&mut self, scale: u32) -> bool {
        self.set_scale(f64::from(scale) / FRACTIONAL_SCALE_DENOM)
    }

    /// Returns true if the scale changed.
    pub(crate) fn set_scale(&mut self, scale: f64) -> bool {
        let changed = self.preferred_scale != scale;
        self.preferred_scale = scale;
        changed
    }

    pub(crate) fn wl_surface(&self) -> &WlSurface {
        &self.surface_proxy
    }

    /// Extensions, then the role object, then the wl_surface.
    pub(crate) fn destroy(self) {
        self.extensions.destroy();
        self.role.destroy();
        self.surface_proxy.destroy();
    }
}
