mod globals;
mod input;

use std::collections::VecDeque;

use wayland_client::protocol::wl_compositor::WlCompositor;
use wayland_client::protocol::wl_shm::WlShm;
use wayland_client::protocol::wl_subcompositor::WlSubcompositor;
use wayland_client::{Connection, Dispatch, QueueHandle, delegate_noop};
use wayland_client::globals::GlobalList;
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_v1::{self, WpFractionalScaleV1};
use wayland_protocols::wp::{
    fractional_scale::v1::client::wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1,
    viewporter::client::wp_viewporter::WpViewporter
};
use wayland_protocols::xdg::{
    activation::v1::client::xdg_activation_v1::XdgActivationV1,
    shell::client::xdg_wm_base::{self, XdgWmBase}
};
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_shell_v1::ZwlrLayerShellV1;

use crate::error::WaylandError;
use crate::event::WaylandEvent;
use crate::input::SeatManager;
use crate::output::OutputManager;
use crate::globals::Globals;
use crate::surface::{SurfaceId, SurfaceManager};

pub struct WaylandState {
    globals: Globals,
    surfaces: SurfaceManager,
    outputs: OutputManager,
    seats: SeatManager,
    events: VecDeque<WaylandEvent>,
}

impl WaylandState {
    pub fn new(
        global_list: &GlobalList,
        queue_handle: &QueueHandle<WaylandState>
    ) -> Result<Self, WaylandError> {
        Ok(Self {
            globals: Globals::new(global_list, queue_handle)?,
            surfaces: SurfaceManager::default(),
            outputs: OutputManager::default(),
            seats: SeatManager::default(),
            events: VecDeque::new(),
        })
    }
}

// ================= Core =================
delegate_noop!(WaylandState: WlCompositor);
delegate_noop!(WaylandState: WlShm);
delegate_noop!(WaylandState: WlSubcompositor);

// ================= Shell surfaces =================
delegate_noop!(WaylandState: ZwlrLayerShellV1);

// XDG Shell
impl Dispatch<XdgWmBase, ()> for WaylandState {
    fn event(
        _state: &mut Self,
        wm_base: &XdgWmBase,
        event: xdg_wm_base::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        match event {
            xdg_wm_base::Event::Ping { serial } => {
                wm_base.pong(serial);
            }

            _ => {}
        }
    }
}

// ================= Optional features =================
delegate_noop!(WaylandState: WpViewporter);

// Fractional scaling
delegate_noop!(WaylandState: WpFractionalScaleManagerV1);

impl Dispatch<WpFractionalScaleV1, SurfaceId> for WaylandState {
    fn event(
        state: &mut Self,
        _proxy: &WpFractionalScaleV1,
        event: wp_fractional_scale_v1::Event,
        surface_id: &SurfaceId,
        _connection: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        match event {
            wp_fractional_scale_v1::Event::PreferredScale { scale } => {
                if let Some(surface) = state.surfaces.get_mut(*surface_id) {
                    surface.set_preferred_scale(scale);
                }
            }

            _ => {}
        }
    }
}

delegate_noop!(WaylandState: XdgActivationV1);
