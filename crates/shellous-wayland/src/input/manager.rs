use std::collections::HashMap;

use wayland_client::protocol::wl_seat::WlSeat;

use crate::input::{Seat, SeatId, SeatInfo};

#[derive(Default)]
pub struct SeatManager {
    seats: HashMap<SeatId, Seat>,
}

impl SeatManager {
    pub fn insert(&mut self, id: SeatId, proxy: WlSeat) {
        self.remove(id);
        self.seats.insert(id, Seat::new(proxy));
    }

    pub fn get(&self, id: SeatId) -> Option<&SeatInfo> {
        self.seats.get(&id).map(Seat::info)
    }

    pub fn remove(&mut self, id: SeatId) -> Option<SeatInfo> {
        self.seats.remove(&id).map(Seat::release)
    }
}
