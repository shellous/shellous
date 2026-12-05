//! Surfaces: the public [`Surface`] and its id and state, the crate's
//! surface store, the per-surface extensions (viewport, fractional scale)
//! and the `wl_surface` events.

use std::ptr::NonNull;

use raw_window_handle::{
    HandleError, HasWindowHandle, RawWindowHandle, WaylandWindowHandle, WindowHandle,
};
use shellous_types::Size;
use slotmap::{SlotMap, new_key_type};
use wayland_client::protocol::wl_surface::{self, WlSurface};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, delegate_noop};
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_v1::{
    self, WpFractionalScaleV1,
};
use wayland_protocols::wp::viewporter::client::wp_viewport::WpViewport;

use crate::config::SurfaceConfig;
use crate::error::WaylandError;
use crate::event::WaylandEvent;
use crate::globals::Globals;
use crate::output::OutputManager;
use crate::role::{LayerRole, SurfaceRole, XdgRole};
use crate::state::WaylandState;

new_key_type! {
    pub struct SurfaceId;
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum SurfaceState {
    /// Created but only client side
    #[default]
    Unconfigured,
    /// Created and communicated to compositor
    AwaitingConfigure,
    /// Created, communicated to compositor, and accepted
    Configured,
    /// Compositor is no longer showing the surface and it should be destroyed
    Closed,
}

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
            size: Size::ZERO,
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
        if let Some(w) = c.width {
            self.size.width = w;
        }
        if let Some(h) = c.height {
            self.size.height = h;
        }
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

/// So renderers (EGL, Vulkan) can draw on the surface.
impl HasWindowHandle for Surface {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let ptr =
            NonNull::new(self.wl_surface().id().as_ptr().cast()).ok_or(HandleError::Unavailable)?;
        let raw = RawWindowHandle::Wayland(WaylandWindowHandle::new(ptr));
        // SAFETY: the wl_surface is destroyed only by `Surface::destroy`,
        // which consumes the surface, so it outlives this borrow.
        Ok(unsafe { WindowHandle::borrow_raw(raw) })
    }
}

/// Lowest level common configuration that applies to all surfaces
#[derive(Default)]
pub(crate) struct Configure {
    pub(crate) width: Option<u32>,
    pub(crate) height: Option<u32>,
}

impl Configure {
    pub(crate) fn from_wire(w: impl TryInto<u32>, h: impl TryInto<u32>) -> Self {
        let nz = |v: Option<u32>| v.filter(|&v| v > 0);
        Self { width: nz(w.try_into().ok()), height: nz(h.try_into().ok()) }
    }
}

/// What creating a surface needs from the state.
pub(crate) struct Ctx<'a> {
    pub(crate) globals: &'a Globals,
    pub(crate) outputs: &'a OutputManager,
    pub(crate) qh: &'a QueueHandle<WaylandState>,
}

#[derive(Default)]
pub(crate) struct SurfaceManager {
    surfaces: SlotMap<SurfaceId, Surface>,
}

impl SurfaceManager {
    pub(crate) fn create(
        &mut self,
        ctx: &Ctx,
        config: SurfaceConfig,
    ) -> Result<SurfaceId, WaylandError> {
        // The id is the wl_surface's user data, so input events can map back to it.
        let id = self
            .surfaces
            .insert_with_key(|id| Surface::new(ctx.globals.compositor.create_surface(ctx.qh, id)));
        let wl_surface = self.surfaces[id].wl_surface().clone();

        self.surfaces[id].set_extensions(Extensions::attach(ctx, &wl_surface, id));

        match self.assign_role(ctx, id, &wl_surface, config) {
            Ok(role) => {
                self.surfaces[id].assign_role(role);
                Ok(id)
            }
            Err(e) => {
                if let Some(s) = self.surfaces.remove(id) {
                    s.destroy();
                }
                Err(e)
            }
        }
    }

    fn assign_role(
        &self,
        ctx: &Ctx,
        id: SurfaceId,
        wl: &WlSurface,
        config: SurfaceConfig,
    ) -> Result<SurfaceRole, WaylandError> {
        match config {
            SurfaceConfig::Layer(c) => LayerRole::create(ctx, wl, id, c),
            SurfaceConfig::Toplevel(c) => XdgRole::toplevel(ctx, wl, id, c),
        }
    }

    pub(crate) fn get(&self, id: SurfaceId) -> Option<&Surface> {
        self.surfaces.get(id)
    }

    pub(crate) fn get_mut(&mut self, id: SurfaceId) -> Option<&mut Surface> {
        self.surfaces.get_mut(id)
    }

    pub(crate) fn remove(&mut self, id: SurfaceId) -> Option<Surface> {
        self.surfaces.remove(id)
    }
}

/// Optional per-surface objects that don't depend on the role.
#[derive(Default)]
pub(crate) struct Extensions {
    fractional_scale: Option<WpFractionalScaleV1>,
    viewport: Option<WpViewport>,
}

impl Extensions {
    pub(crate) fn attach(ctx: &Ctx, wl_surface: &WlSurface, id: SurfaceId) -> Self {
        Self {
            // Fractional scale is useless without a viewport to apply it.
            fractional_scale: ctx
                .globals
                .fractional_scale
                .as_ref()
                .filter(|_| ctx.globals.viewporter.is_some())
                .map(|m| m.get_fractional_scale(wl_surface, ctx.qh, id)),
            viewport: ctx
                .globals
                .viewporter
                .as_ref()
                .map(|v| v.get_viewport(wl_surface, ctx.qh, ())),
        }
    }

    /// Scales any attached buffer to `size` logical pixels. Skipped for empty
    /// sizes: a zero destination is a protocol error.
    pub(crate) fn set_destination(&self, size: Size) {
        let (Some(viewport), Ok(w), Ok(h)) =
            (&self.viewport, i32::try_from(size.width), i32::try_from(size.height))
        else {
            return;
        };
        if w > 0 && h > 0 {
            viewport.set_destination(w, h);
        }
    }

    pub(crate) fn destroy(self) {
        if let Some(f) = self.fractional_scale {
            f.destroy();
        }
        if let Some(v) = self.viewport {
            v.destroy();
        }
    }
}

impl Dispatch<WlSurface, SurfaceId> for WaylandState {
    fn event(
        state: &mut Self,
        _proxy: &WlSurface,
        event: wl_surface::Event,
        id: &SurfaceId,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        // Integer scale (wl_surface v6) is only a fallback for compositors
        // without wp_fractional_scale_v1, which reports the exact scale.
        let wl_surface::Event::PreferredBufferScale { factor } = event else { return };
        if state.uses_fractional_scale() {
            return;
        }
        let has_viewporter = state.has_viewporter();
        let Some(surface) = state.surface_mut(*id) else { return };
        if !surface.set_scale(f64::from(factor)) {
            return;
        }
        // With a viewport, its destination maps the buffer to logical size.
        // Without one, the compositor must be told the buffer scale.
        if !has_viewporter && surface.wl_surface().version() >= 3 {
            surface.wl_surface().set_buffer_scale(factor);
        }
        state.push_event(WaylandEvent::SurfaceScaleChanged { id: *id, scale: f64::from(factor) });
    }
}

impl Dispatch<WpFractionalScaleV1, SurfaceId> for WaylandState {
    fn event(
        state: &mut Self,
        _proxy: &WpFractionalScaleV1,
        event: wp_fractional_scale_v1::Event,
        id: &SurfaceId,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = event
            && let Some(surface) = state.surface_mut(*id)
            && surface.set_fractional_scale(scale)
        {
            let scale = surface.preferred_scale();
            state.push_event(WaylandEvent::SurfaceScaleChanged { id: *id, scale });
        }
    }
}

delegate_noop!(WaylandState: WpViewport);

#[cfg(test)]
mod tests {
    use super::Configure;

    #[test]
    fn zero_means_client_decides() {
        let c = Configure::from_wire(0u32, 600u32);
        assert_eq!((c.width, c.height), (None, Some(600)));
    }

    #[test]
    fn negative_xdg_sizes_are_ignored() {
        let c = Configure::from_wire(-1i32, 480i32);
        assert_eq!((c.width, c.height), (None, Some(480)));
    }
}
