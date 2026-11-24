use wayland_client::protocol::wl_surface::{self, WlSurface};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, delegate_noop};
use wayland_protocols::xdg::shell::client::xdg_wm_base::{self, XdgWmBase};
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_shell_v1::ZwlrLayerShellV1;

use crate::event::WaylandEvent;
use crate::state::WaylandState;
use crate::surface::SurfaceId;

delegate_noop!(WaylandState: ZwlrLayerShellV1);

impl Dispatch<XdgWmBase, ()> for WaylandState {
    fn event(
        _state: &mut Self,
        wm_base: &XdgWmBase,
        event: xdg_wm_base::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            wm_base.pong(serial);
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
