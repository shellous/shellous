use wayland_client::QueueHandle;
use wayland_client::globals::GlobalList;
use wayland_client::protocol::{
    wl_compositor::WlCompositor,
    wl_shm::WlShm,
    wl_subcompositor::WlSubcompositor
};
use wayland_protocols::wp::{
    fractional_scale::v1::client::wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1,
    viewporter::client::wp_viewporter::WpViewporter
};
use wayland_protocols::xdg::{
    activation::v1::client::xdg_activation_v1::XdgActivationV1,
    shell::client::xdg_wm_base::XdgWmBase
};
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_shell_v1::ZwlrLayerShellV1;

use crate::error::WaylandError;
use crate::state::WaylandState;

pub struct Globals {
    // Core
    pub compositor:    WlCompositor,
    pub shm:           Option<WlShm>,
    pub subcompositor: Option<WlSubcompositor>,

    // Shell surfaces
    pub layer_shell: Option<ZwlrLayerShellV1>,
    pub xdg_wm_base: Option<XdgWmBase>,

    // Optional features
    pub viewporter:       Option<WpViewporter>,
    pub fractional_scale: Option<WpFractionalScaleManagerV1>,
    pub activation:       Option<XdgActivationV1>,
}

impl Globals {
    pub fn new(globals: &GlobalList, queue_handle: &QueueHandle<WaylandState>) -> Result<Self, WaylandError> {
        Ok(Self {
            compositor:    globals.bind::<WlCompositor, _, _>(queue_handle, 1..=1, ())?,
            shm:           globals.bind::<WlShm, _, _>(queue_handle, 1..=1, ()).ok(),
            subcompositor: globals.bind::<WlSubcompositor, _, _>(queue_handle, 1..=1, ()).ok(),

            layer_shell: globals.bind::<ZwlrLayerShellV1, _, _>(queue_handle, 1..=1, ()).ok(),
            xdg_wm_base: globals.bind::<XdgWmBase, _, _>(queue_handle, 1..=1, ()).ok(),

            viewporter:       globals.bind::<WpViewporter, _, _>(queue_handle, 1..=1, ()).ok(),
            fractional_scale: globals.bind::<WpFractionalScaleManagerV1, _, _>(queue_handle, 1..=1, ()).ok(),
            activation:       globals.bind::<XdgActivationV1, _, _>(queue_handle, 1..=1, ()).ok(),
        })
    }
}
