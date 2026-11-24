use wayland_client::{Connection, Dispatch, QueueHandle};
use wayland_client::globals::GlobalListContents;
use wayland_client::protocol::wl_registry::{self, WlRegistry};

use crate::state::WaylandState;

impl Dispatch<WlRegistry, GlobalListContents> for WaylandState {
    fn event(
        state: &mut Self,
        registry: &WlRegistry,
        event: wl_registry::Event,
        _udata: &GlobalListContents,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global { name, interface, version } => {
                state.bind_global(registry, name, &interface, version);
            }

            wl_registry::Event::GlobalRemove { name } => state.remove_global(name),

            // `wl_registry::Event` is non-exhaustive.
            _ => {}
        }
    }
}
