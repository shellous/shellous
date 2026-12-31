//! Pointer, keyboard and touch events, turned into [`WaylandEvent`]s for
//! the surface that has focus.

use std::sync::Arc;

use wayland_client::protocol::wl_keyboard::{self, KeyState, KeymapFormat, WlKeyboard};
use wayland_client::protocol::wl_pointer::{self, Axis, AxisSource, ButtonState, WlPointer};
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::protocol::wl_touch::{self, WlTouch};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, WEnum};

use shellous_types::{KeyState as Pressed, Modifiers};

use crate::event::{Keymap, ScrollSource, WaylandEvent};
use crate::keyboard::{Xkb, untranslated};
use crate::seat::SeatId;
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
        proxy: &WlPointer,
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
                seat.pointer_entered(serial);
                WaylandEvent::PointerEnter { seat: seat_id, surface, x: surface_x, y: surface_y }
            }

            wl_pointer::Event::Leave { .. } => {
                // Use our focus, not the event's surface: that may already be destroyed.
                let Some(surface) = seat.pointer_focus.take() else { return };
                seat.pointer_left();
                WaylandEvent::PointerLeave { seat: seat_id, surface }
            }

            wl_pointer::Event::Motion { time, surface_x, surface_y } => {
                let Some(surface) = seat.pointer_focus else { return };
                WaylandEvent::PointerMotion {
                    seat: seat_id,
                    surface,
                    x: surface_x,
                    y: surface_y,
                    time,
                }
            }

            wl_pointer::Event::Button {
                time, button, state: WEnum::Value(button_state), ..
            } => {
                let Some(surface) = seat.pointer_focus else { return };
                let pressed = button_state == ButtonState::Pressed;
                WaylandEvent::PointerButton { seat: seat_id, surface, button, pressed, time }
            }

            // A frame's scroll comes in pieces (amounts per axis, where it
            // comes from, fingers lifted) in no fixed order: collected here,
            // sent as one event at `frame`. Before seat v5 there are no
            // frames: each amount is sent at once (those are mostly wheels).
            wl_pointer::Event::Axis { time, axis: WEnum::Value(axis), value } => {
                let scroll = &mut seat.scroll;
                match axis {
                    Axis::HorizontalScroll => scroll.dx += value,
                    _ => scroll.dy += value,
                }
                scroll.time = time;
                scroll.pending = true;
                if proxy.version() < wl_pointer::EVT_FRAME_SINCE {
                    let Some(event) = seat.take_scroll(seat_id) else { return };
                    event
                } else {
                    return;
                }
            }

            wl_pointer::Event::AxisSource { axis_source: WEnum::Value(source) } => {
                seat.scroll.source = Some(match source {
                    AxisSource::Wheel | AxisSource::WheelTilt => ScrollSource::Wheel,
                    AxisSource::Finger => ScrollSource::Finger,
                    _ => ScrollSource::Continuous,
                });
                return;
            }

            // Fingers lifted (or a wheel stopped): kinetic scrolling may start.
            wl_pointer::Event::AxisStop { time, .. } => {
                seat.scroll.stop = true;
                seat.scroll.time = time;
                seat.scroll.pending = true;
                return;
            }

            wl_pointer::Event::Frame => {
                let Some(event) = seat.take_scroll(seat_id) else { return };
                event
            }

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
                seat.xkb = Xkb::from_fd(&fd, size);
                WaylandEvent::KeyboardKeymap {
                    seat: seat_id,
                    keymap: Keymap { fd: Arc::new(fd), size },
                }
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
                // The seat is bound below v10, so no `Repeated`: repeats are ours.
                let state = if key_state == KeyState::Released {
                    Pressed::Released
                } else {
                    Pressed::Pressed
                };
                let key = match &seat.xkb {
                    Some(xkb) => xkb.translate(key, state),
                    None => untranslated(key, state),
                };
                WaylandEvent::Key { seat: seat_id, surface, key, time }
            }

            wl_keyboard::Event::Modifiers {
                mods_depressed,
                mods_latched,
                mods_locked,
                group,
                ..
            } => {
                let modifiers = match &mut seat.xkb {
                    Some(xkb) => {
                        xkb.update_modifiers(mods_depressed, mods_latched, mods_locked, group);
                        xkb.modifiers()
                    }
                    None => Modifiers::default(),
                };
                WaylandEvent::KeyboardModifiers {
                    seat: seat_id,
                    depressed: mods_depressed,
                    latched: mods_latched,
                    locked: mods_locked,
                    group,
                    modifiers,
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

/// The scroll in a pointer frame so far.
#[derive(Debug, Default)]
pub(crate) struct PendingScroll {
    dx: f64,
    dy: f64,
    source: Option<ScrollSource>,
    stop: bool,
    time: u32,
    /// Something to send at the end of the frame.
    pending: bool,
}

impl crate::seat::Seat {
    /// The frame's scroll as one event, if there was any; resets it.
    fn take_scroll(&mut self, seat: SeatId) -> Option<WaylandEvent> {
        let scroll = std::mem::take(&mut self.scroll);
        let surface = self.pointer_focus.filter(|_| scroll.pending)?;
        Some(WaylandEvent::PointerScroll {
            seat,
            surface,
            dx: scroll.dx,
            dy: scroll.dy,
            // No source (seat before v5): mostly wheels.
            source: scroll.source.unwrap_or(ScrollSource::Wheel),
            stop: scroll.stop,
            time: scroll.time,
        })
    }
}
