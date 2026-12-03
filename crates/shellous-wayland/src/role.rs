//! Surface roles: what a `wl_surface` is to the compositor, and the role
//! objects' configure and close events.
//!
//! - `ZwlrLayerSurfaceV1` (wlroots layer shell): a surface on one of four
//!   z-depth layers, for bars, panels and overlays.
//! - `XdgSurface` (xdg-shell): a generic surface that needs a more specific
//!   role, `XdgToplevel` (a normal window) or `XdgPopup` (menus, dropdowns;
//!   not supported yet).

use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle};
use wayland_protocols::xdg::shell::client::xdg_surface::{self, XdgSurface};
use wayland_protocols::xdg::shell::client::xdg_toplevel::{self, XdgToplevel};
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1::{self, ZwlrLayerSurfaceV1};

use crate::config::{LayerConfig, ToplevelConfig};
use crate::error::WaylandError;
use crate::state::WaylandState;
use crate::surface::{Configure, Ctx, SurfaceId, SurfaceState};

pub(crate) enum SurfaceRole {
    Unassigned,
    Layer(LayerRole),
    Xdg(XdgRole), // TopLevel and Popup share this
}

impl SurfaceRole {
    pub(crate) fn initial_state(&self) -> SurfaceState {
        match self {
            Self::Unassigned => SurfaceState::Unconfigured,
            Self::Layer(_) | Self::Xdg(_) => SurfaceState::AwaitingConfigure,
        }
    }

    pub(crate) fn destroy(self) {
        match self {
            Self::Unassigned      => {}
            Self::Layer(r)        => r.destroy(),
            Self::Xdg(r)          => r.destroy(),
        }
    }

    pub(crate) fn as_xdg_mut(&mut self) -> Option<&mut XdgRole> {
        if let Self::Xdg(r) = self { Some(r) } else { None }
    }
}

// Layer shell.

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

// xdg-shell.

enum XdgKind {
    Toplevel(XdgToplevel),
    // TODO: popups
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
