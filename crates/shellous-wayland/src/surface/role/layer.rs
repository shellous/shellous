use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, protocol::wl_surface::WlSurface};
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1::{self, ZwlrLayerSurfaceV1};

use crate::{LayerConfig, SurfaceId, WaylandError};
use crate::{
    state::WaylandState,
    surface::{Configure, SurfaceRole, manager::Ctx}
};

pub(crate) struct LayerRole {
    layer_surface: ZwlrLayerSurfaceV1
}

impl LayerRole {
    pub(crate) fn create(
        ctx: &Ctx,
        wl_surface: &WlSurface,
        id: SurfaceId,
        config: LayerConfig,
    ) -> Result<SurfaceRole, WaylandError> {
        let shell  = ctx.globals.layer_shell()?;
        config.keyboard_interactivity.check(shell.version())?;
        let output = ctx.outputs.resolve(config.output)?;

        let layer_surface = shell.get_layer_surface(
            wl_surface,
            output,
            config.layer.into_wayland(),
            config.namespace,
            ctx.qh,
            id
        );
        layer_surface.set_size(config.size.width, config.size.height);
        layer_surface.set_anchor(config.anchor.to_wayland());
        layer_surface.set_margin(config.margin.top, config.margin.right, config.margin.bottom, config.margin.left);
        layer_surface.set_exclusive_zone(config.exclusive_zone);
        layer_surface.set_keyboard_interactivity(config.keyboard_interactivity.to_wayland());
        wl_surface.commit();

        Ok(SurfaceRole::Layer(Self { layer_surface }))
    }

    pub(crate) fn destroy(self) {
        self.layer_surface.destroy();
    }
}

impl Dispatch<ZwlrLayerSurfaceV1, SurfaceId> for WaylandState {
    fn event(
        state: &mut Self,
        ls: &ZwlrLayerSurfaceV1,
        event: zwlr_layer_surface_v1::Event,
        id: &SurfaceId,
        _conn: &Connection,
        _qh: &QueueHandle<Self>
    ) {
        match event {
            zwlr_layer_surface_v1::Event::Configure { serial, width, height } => {
                ls.ack_configure(serial);
                state.finish_configure(*id, Configure::from_wire(width, height));
            }

            zwlr_layer_surface_v1::Event::Closed => state.request_close(*id),

            _ => {}
        }
    }
}
