use wayland_client::globals::{GlobalList, registry_queue_init};
use wayland_client::{Connection, EventQueue};

use crate::output::OutputManager;
// use crate::globals::Capabilities;
use crate::state::WaylandState;
use crate::surface::{SurfaceConfig, SurfaceId, SurfaceManager};
use crate::error::WaylandError;

pub struct Wayland {
    connection: Connection,
    global_list: GlobalList,
    event_queue: EventQueue<WaylandState>,
    state: WaylandState,
}

impl Wayland {
    pub fn connect() -> Result<Self, WaylandError> {
        let connection = Connection::connect_to_env()?;

        let (global_list, event_queue) =
            registry_queue_init::<WaylandState>(&connection)?;

        let qh = event_queue.handle();
        let state = WaylandState::new(&global_list, &qh)?;

        Ok(Self {
            connection,
            global_list,
            event_queue,
            state,
        })
    }

    pub fn dispatch(&mut self) -> Result<(), WaylandError> {
        todo!()
    }

    pub fn flush(&self) -> Result<(), WaylandError> {
        todo!()
    }

    pub fn create_surface(
        &mut self,
        config: SurfaceConfig,
    ) -> Result<SurfaceId, WaylandError> {
        todo!()
    }

    pub fn destroy_surface(
        &mut self,
        id: SurfaceId,
    ) -> Result<(), WaylandError> {
        todo!()
    }

    pub fn surfaces(&self) -> &SurfaceManager {
        todo!()
    }

    pub fn outputs(&self) -> &OutputManager {
        todo!()
    }

    // pub fn capabilities(&self) -> &Capabilities {
    //     todo!()
    // }
}
