use wayland_client::protocol::wl_surface::{self, WlSurface};
use wayland_client::{Connection, Dispatch, QueueHandle, delegate_noop};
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
        if let wl_surface::Event::PreferredBufferScale { factor } = event
            && !state.has_fractional_scale()
            && let Some(surface) = state.surface_mut(*id)
            && surface.set_scale(f64::from(factor))
        {
            state.push_event(WaylandEvent::SurfaceScaleChanged { id: *id, scale: f64::from(factor) });
        }
    }
}
