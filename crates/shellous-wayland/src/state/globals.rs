use wayland_client::{Dispatch, globals::GlobalListContents};
use wayland_client::protocol::wl_registry::{self, WlRegistry};

use crate::state::WaylandState;

impl Dispatch<WlRegistry, GlobalListContents> for WaylandState {
    fn event(
        _state: &mut Self,
        _registry: &WlRegistry,
        _event: wl_registry::Event,
        _data: &GlobalListContents,
        _conn: &wayland_client::Connection,
        _qh: &wayland_client::QueueHandle<Self>,
    ) {
    }
}
