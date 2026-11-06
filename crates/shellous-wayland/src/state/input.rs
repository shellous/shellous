use wayland_client::protocol::wl_keyboard::{self, WlKeyboard};
use wayland_client::protocol::wl_touch::{self, WlTouch};
use wayland_client::{Connection, Dispatch, QueueHandle};
use wayland_client::protocol::wl_pointer::{self, WlPointer};

use crate::input::SeatId;
use crate::state::WaylandState;

impl Dispatch<WlPointer, SeatId> for WaylandState {
    fn event(
        _state: &mut Self,
        _proxy: &WlPointer,
        _event: wl_pointer::Event,
        _id: &SeatId,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        // Pointer events will be handled here.
        todo!()
    }
}

impl Dispatch<WlKeyboard, SeatId> for WaylandState {
    fn event(
        _state: &mut Self,
        _proxy: &WlKeyboard,
        _event: wl_keyboard::Event,
        _id: &SeatId,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        // Keyboard events will be handled here.
        todo!()
    }
}

impl Dispatch<WlTouch, SeatId> for WaylandState {
    fn event(
        _state: &mut Self,
        _proxy: &WlTouch,
        _event: wl_touch::Event,
        _id: &SeatId,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        // Touch events will be handled here.
        todo!()
    }
}
