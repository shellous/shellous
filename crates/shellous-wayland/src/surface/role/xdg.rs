use wayland_client::{Connection, Dispatch, QueueHandle, protocol::wl_surface::WlSurface};
use wayland_protocols::xdg::shell::client::{
    xdg_surface::{self, XdgSurface},
    xdg_toplevel::{self, XdgToplevel}
};

use crate::{SurfaceId, ToplevelConfig, WaylandError};
use crate::{
    state::WaylandState,
    surface::{SurfaceRole, configure::Configure, manager::Ctx}
};

enum XdgKind {
    Toplevel(XdgToplevel),
    // Popup(XdgPopup)
}

pub(crate) struct XdgRole {
    xdg_surface: XdgSurface,
    kind: XdgKind,
    pending: Configure,
}

impl XdgRole {
    pub(crate) fn toplevel(
        ctx: &Ctx,
        wl_surface: &WlSurface,
        id: SurfaceId,
        config: ToplevelConfig,
    ) -> Result<SurfaceRole, WaylandError> {
        let wm_base = ctx.globals.xdg_wm_base()?;
        let xdg = wm_base.get_xdg_surface(wl_surface, ctx.qh, id);
        let toplevel  = xdg.get_toplevel(ctx.qh, id);
        toplevel.set_title(config.title);
        toplevel.set_app_id(config.app_id);
        if let Some((w, h)) = config.min_size { toplevel.set_min_size(w, h); }
        if let Some((w, h)) = config.max_size { toplevel.set_max_size(w, h); }
        wl_surface.commit();

        Ok(SurfaceRole::Xdg(Self {
            xdg_surface: xdg,
            kind: XdgKind::Toplevel(toplevel),
            pending: Configure::default(),
        }))
    }

    pub(crate) fn destroy(self) {
        match self.kind {
            XdgKind::Toplevel(t) => t.destroy(),
            // XdgKind::Popup(p)    => p.destroy(),
        }
        self.xdg_surface.destroy();
    }
}

// Shared by all xdg surfaces: this is the one place XDG configure is acked.
impl Dispatch<XdgSurface, SurfaceId> for WaylandState {
    fn event(
        state: &mut Self,
        xdg: &XdgSurface,
        event: xdg_surface::Event,
        id: &SurfaceId,
        _conn: &Connection,
        _qh: &QueueHandle<Self>
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            xdg.ack_configure(serial);

            let Some(role) = state
                .surface_mut(*id)
                .and_then(|s| s.role_mut().as_xdg_mut())
            else {
                return
            };

            let pending = std::mem::take(&mut role.pending);
            state.finish_configure(*id, pending);
        }
    }
}

impl Dispatch<XdgToplevel, SurfaceId> for WaylandState {
    fn event(
        state: &mut Self,
        _toplevel: &XdgToplevel,
        event: xdg_toplevel::Event,
        id: &SurfaceId,
        _conn: &Connection,
        _qh: &QueueHandle<Self>
    ) {
        match event {
            xdg_toplevel::Event::Configure { width, height, .. } => {
                if let Some(role) = state
                    .surface_mut(*id)
                    .and_then(|s| s.role_mut().as_xdg_mut())
                {
                    role.pending = Configure::from_wire(width, height);
                }
            }

            xdg_toplevel::Event::Close => state.request_close(*id),

            _ => {}
        }
    }
}
