use std::sync::Arc;

use wayland_client::protocol::wl_keyboard::{self, KeyState, KeymapFormat, WlKeyboard};
use wayland_client::protocol::wl_pointer::{self, Axis, ButtonState, WlPointer};
use wayland_client::protocol::wl_seat::{self, WlSeat};
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::protocol::wl_touch::{self, WlTouch};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, WEnum};

use crate::event::{Keymap, ScrollAxis, WaylandEvent};
use crate::input::SeatId;
use crate::state::WaylandState;
use crate::surface::SurfaceId;

/// Every surface we create carries its `SurfaceId` as user data.
fn surface_id(surface: &WlSurface) -> Option<SurfaceId> {
    let id = surface.data::<SurfaceId>().copied();
    if id.is_none() {
        tracing::warn!(surface = %surface.id(), "input focus on a surface shellous did not create");
    }
    id
}

impl Dispatch<WlPointer, SeatId> for WaylandState {
    fn event(
        state: &mut Self,
        _proxy: &WlPointer,
        event: wl_pointer::Event,
        id: &SeatId,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        let seat_id = *id;
        let Some(seat) = state.get_seat_mut(seat_id) else { return };

        let event = match event {
            wl_pointer::Event::Enter { serial, surface, surface_x, surface_y } => {
                let Some(surface) = surface_id(&surface) else { return };
                seat.pointer_focus = Some(surface);
                seat.set_default_cursor(serial);
                WaylandEvent::PointerEnter { seat: seat_id, surface, x: surface_x, y: surface_y }
            }

            wl_pointer::Event::Leave { .. } => {
                // Use our focus, not the event's surface: that may already be destroyed.
                let Some(surface) = seat.pointer_focus.take() else { return };
                WaylandEvent::PointerLeave { seat: seat_id, surface }
            }

            wl_pointer::Event::Motion { time, surface_x, surface_y } => {
                let Some(surface) = seat.pointer_focus else { return };
                WaylandEvent::PointerMotion { seat: seat_id, surface, x: surface_x, y: surface_y, time }
            }

            wl_pointer::Event::Button { time, button, state: WEnum::Value(button_state), .. } => {
                let Some(surface) = seat.pointer_focus else { return };
                let pressed = button_state == ButtonState::Pressed;
                WaylandEvent::PointerButton { seat: seat_id, surface, button, pressed, time }
            }

            wl_pointer::Event::Axis { time, axis: WEnum::Value(axis), value } => {
                let Some(surface) = seat.pointer_focus else { return };
                let axis = match axis {
                    Axis::HorizontalScroll => ScrollAxis::Horizontal,
                    _ => ScrollAxis::Vertical,
                };
                WaylandEvent::PointerScroll { seat: seat_id, surface, axis, value, time }
            }

            // TODO: group axis events by `wl_pointer.frame` and use `axis_value120`
            // (v8) for discrete wheel steps once scroll widgets need them.
            _ => return,
        };

        state.push_event(event);
    }
}

impl Dispatch<WlKeyboard, SeatId> for WaylandState {
    fn event(
        state: &mut Self,
        _proxy: &WlKeyboard,
        event: wl_keyboard::Event,
        id: &SeatId,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        let seat_id = *id;
        let Some(seat) = state.get_seat_mut(seat_id) else { return };

        let event = match event {
            wl_keyboard::Event::Keymap { format: WEnum::Value(KeymapFormat::XkbV1), fd, size } => {
                WaylandEvent::KeyboardKeymap { seat: seat_id, keymap: Keymap { fd: Arc::new(fd), size } }
            }

            wl_keyboard::Event::Enter { surface, .. } => {
                let Some(surface) = surface_id(&surface) else { return };
                seat.keyboard_focus = Some(surface);
                WaylandEvent::KeyboardEnter { seat: seat_id, surface }
            }

            wl_keyboard::Event::Leave { .. } => {
                let Some(surface) = seat.keyboard_focus.take() else { return };
                WaylandEvent::KeyboardLeave { seat: seat_id, surface }
            }

            wl_keyboard::Event::Key { time, key, state: WEnum::Value(key_state), .. } => {
                let Some(surface) = seat.keyboard_focus else { return };
                // `Repeated` (v10) counts as pressed.
                let pressed = key_state != KeyState::Released;
                WaylandEvent::Key { seat: seat_id, surface, key, pressed, time }
            }

            wl_keyboard::Event::Modifiers { mods_depressed, mods_latched, mods_locked, group, .. } => {
                WaylandEvent::KeyboardModifiers {
                    seat: seat_id,
                    depressed: mods_depressed,
                    latched: mods_latched,
                    locked: mods_locked,
                    group,
                }
            }

            wl_keyboard::Event::RepeatInfo { rate, delay } => {
                WaylandEvent::KeyboardRepeat { seat: seat_id, rate, delay }
            }

            _ => return,
        };

        state.push_event(event);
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
        // Touch is bound so the seat is complete, but events are not surfaced yet.
    }
}

impl Dispatch<WlSeat, SeatId> for WaylandState {
    fn event(
        state: &mut Self,
        _proxy: &WlSeat,
        event: wl_seat::Event,
        id: &SeatId,
        _conn: &Connection,
        qh: &QueueHandle<Self>
    ) {
        let id = *id;
        let Some((seat, globals)) = state.seat_and_globals(id) else { return };

        match event {
            wl_seat::Event::Capabilities { capabilities: WEnum::Value(caps) } => {
                seat.update_capabilities(caps, globals.cursor_shape.as_ref(), qh, id);
            }

            wl_seat::Event::Name { name } => seat.set_name(name),

            _ => return,
        }

        let first = seat.first_announcement();
        let info = seat.info().clone();
        state.push_event(
            if first {
                WaylandEvent::SeatAdded { id, info }
            } else {
                WaylandEvent::SeatChanged { id, info }
            }
        );
    }
}
