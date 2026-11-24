use wayland_client::{Connection, Dispatch, QueueHandle, delegate_noop, protocol::wl_surface::WlSurface};
use wayland_protocols::wp::{
    fractional_scale::v1::client::wp_fractional_scale_v1::{self, WpFractionalScaleV1}, viewporter::client::wp_viewport::WpViewport,
};

use shellous_types::Size;

use super::Ctx;
use crate::{SurfaceId, WaylandEvent, state::WaylandState};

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
            fractional_scale: ctx.globals.fractional_scale.as_ref()
                .filter(|_| ctx.globals.viewporter.is_some())
                .map(|m| m.get_fractional_scale(wl_surface, ctx.qh, id)),
            viewport: ctx.globals.viewporter.as_ref()
                .map(|v| v.get_viewport(wl_surface, ctx.qh, ())),
        }
    }

    /// Scales any attached buffer to `size` logical pixels. Skipped for empty
    /// sizes: a zero destination is a protocol error.
    pub(crate) fn set_destination(&self, size: Size) {
        let (Some(viewport), Ok(w), Ok(h)) = (
            &self.viewport,
            i32::try_from(size.width),
            i32::try_from(size.height),
        ) else {
            return;
        };
        if w > 0 && h > 0 {
            viewport.set_destination(w, h);
        }
    }

    pub(crate) fn destroy(self) {
        if let Some(f) = self.fractional_scale { f.destroy(); }
        if let Some(v) = self.viewport { v.destroy(); }
    }
}

delegate_noop!(WaylandState: WpViewport);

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
