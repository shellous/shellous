use std::collections::HashMap;

use wayland_client::QueueHandle;
use wayland_client::protocol::{wl_registry::WlRegistry, wl_seat::WlSeat};

use crate::{input::{Seat, SeatId}, state::WaylandState};

const MAX_SEAT_VERSION: u32 = 7;

#[derive(Default)]
pub(crate) struct SeatManager {
    seats: HashMap<SeatId, Seat>,
}

impl SeatManager {
    pub(crate) fn bind(
        &mut self,
        registry: &WlRegistry,
        name: u32,
        version: u32,
        qh: &QueueHandle<WaylandState>
    ) -> SeatId {
        let id = SeatId(name);
        let proxy = registry.bind::<WlSeat, _, _>(name, version.min(MAX_SEAT_VERSION), qh, id);
        self.remove(id);
        self.seats.insert(id, Seat::new(proxy));
        id
    }

    pub(crate) fn get_mut(&mut self, id: SeatId) -> Option<&mut Seat> {
        self.seats.get_mut(&id)
    }

    /// Removes the seat. Returns true if it had been announced to the app.
    pub(crate) fn remove(&mut self, id: SeatId) -> Option<bool> {
        let seat = self.seats.remove(&id)?;
        let announced = seat.announced();
        seat.release();
        Some(announced)
    }
}
