//! Seats: their public id and info, the input devices each seat has, and
//! the `wl_seat` events. Device events are in `input.rs`.

use std::collections::HashMap;

use shellous_types::CursorShape;
use wayland_client::protocol::wl_keyboard::WlKeyboard;
use wayland_client::protocol::wl_pointer::WlPointer;
use wayland_client::protocol::wl_registry::WlRegistry;
use wayland_client::protocol::wl_seat::{self, WlSeat};
use wayland_client::protocol::wl_touch::WlTouch;
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, WEnum};
use wayland_protocols::wp::cursor_shape::v1::client::wp_cursor_shape_device_v1::{
    Shape, WpCursorShapeDeviceV1,
};
use wayland_protocols::wp::cursor_shape::v1::client::wp_cursor_shape_manager_v1::WpCursorShapeManagerV1;

use crate::event::WaylandEvent;
use crate::keyboard::Xkb;
use crate::state::WaylandState;
use crate::surface::SurfaceId;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SeatId(pub(crate) u32);

impl std::fmt::Display for SeatId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "#{}", self.0)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SeatInfo {
    pub name: Option<String>,
    pub pointer: bool,
    pub keyboard: bool,
    pub touch: bool,
}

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
        qh: &QueueHandle<WaylandState>,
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

    pub(crate) fn iter(&self) -> impl Iterator<Item = &Seat> {
        self.seats.values()
    }
}

struct Pointer {
    proxy: WlPointer,
    /// Lets the compositor draw the cursor, so we need no cursor theme.
    cursor_shape: Option<WpCursorShapeDeviceV1>,
    /// Serial of the last `enter`, which `set_shape` must quote. `None` while
    /// the pointer is not over one of our surfaces.
    enter_serial: Option<u32>,
}

impl Pointer {
    fn release(self) {
        if let Some(device) = self.cursor_shape {
            device.destroy();
        }
        if self.proxy.version() >= 3 {
            self.proxy.release();
        }
    }
}

pub(crate) struct Seat {
    proxy: WlSeat,
    info: SeatInfo,
    pointer: Option<Pointer>,
    keyboard: Option<WlKeyboard>,
    touch: Option<WlTouch>,
    announced: bool,
    pub(crate) pointer_focus: Option<SurfaceId>,
    pub(crate) keyboard_focus: Option<SurfaceId>,
    /// The keyboard's layout, once the compositor sent it.
    pub(crate) xkb: Option<Xkb>,
    /// The scroll of the current pointer frame, sent when it ends.
    pub(crate) scroll: crate::input::PendingScroll,
}

/// Creates the device when it becomes available, releases it when it goes away.
fn sync_device<T>(
    slot: &mut Option<T>,
    wanted: bool,
    create: impl FnOnce() -> T,
    release: impl FnOnce(T),
) {
    match (wanted, slot.is_some()) {
        (true, false) => *slot = Some(create()),
        (false, true) => {
            if let Some(device) = slot.take() {
                release(device)
            }
        }
        _ => {}
    }
}

fn release_v3<P: Proxy>(proxy: &P, release: impl FnOnce(&P)) {
    if proxy.version() >= 3 {
        release(proxy);
    }
}

fn wl_shape(shape: CursorShape) -> Shape {
    match shape {
        CursorShape::Default => Shape::Default,
        CursorShape::Pointer => Shape::Pointer,
        CursorShape::Text => Shape::Text,
        CursorShape::Grab => Shape::Grab,
        CursorShape::Grabbing => Shape::Grabbing,
        CursorShape::EwResize => Shape::EwResize,
        CursorShape::NsResize => Shape::NsResize,
        CursorShape::NotAllowed => Shape::NotAllowed,
        CursorShape::Wait => Shape::Wait,
        _ => Shape::Default,
    }
}

impl Seat {
    fn new(proxy: WlSeat) -> Self {
        Self {
            proxy,
            info: SeatInfo::default(),
            pointer: None,
            keyboard: None,
            touch: None,
            announced: false,
            pointer_focus: None,
            keyboard_focus: None,
            xkb: None,
            scroll: crate::input::PendingScroll::default(),
        }
    }

    fn update_capabilities(
        &mut self,
        capabilities: wl_seat::Capability,
        cursor_shape: Option<&WpCursorShapeManagerV1>,
        queue_handle: &QueueHandle<WaylandState>,
        id: SeatId,
    ) {
        let pointer_wanted = capabilities.contains(wl_seat::Capability::Pointer);
        let keyboard_wanted = capabilities.contains(wl_seat::Capability::Keyboard);
        let touch_wanted = capabilities.contains(wl_seat::Capability::Touch);

        sync_device(
            &mut self.pointer,
            pointer_wanted,
            || {
                let proxy = self.proxy.get_pointer(queue_handle, id);
                let cursor_shape = cursor_shape.map(|m| m.get_pointer(&proxy, queue_handle, ()));
                Pointer { proxy, cursor_shape, enter_serial: None }
            },
            Pointer::release,
        );

        sync_device(
            &mut self.keyboard,
            keyboard_wanted,
            || self.proxy.get_keyboard(queue_handle, id),
            |k| release_v3(&k, WlKeyboard::release),
        );

        sync_device(
            &mut self.touch,
            touch_wanted,
            || self.proxy.get_touch(queue_handle, id),
            |t| release_v3(&t, WlTouch::release),
        );

        if !pointer_wanted {
            self.pointer_focus = None;
        }
        if !keyboard_wanted {
            self.keyboard_focus = None;
        }

        self.info.pointer = pointer_wanted;
        self.info.keyboard = keyboard_wanted;
        self.info.touch = touch_wanted;
    }

    /// The pointer entered one of our surfaces: show the default cursor
    /// until the view asks for another.
    pub(crate) fn pointer_entered(&mut self, serial: u32) {
        if let Some(p) = &mut self.pointer {
            p.enter_serial = Some(serial);
        }
        self.set_cursor(CursorShape::Default);
    }

    pub(crate) fn pointer_left(&mut self) {
        if let Some(p) = &mut self.pointer {
            p.enter_serial = None;
        }
    }

    /// Shows `shape` over our surface. Does nothing without the
    /// cursor-shape protocol or while the pointer is elsewhere.
    pub(crate) fn set_cursor(&self, shape: CursorShape) {
        let Some(p) = &self.pointer else { return };
        if let (Some(device), Some(serial)) = (&p.cursor_shape, p.enter_serial) {
            device.set_shape(serial, wl_shape(shape));
        }
    }

    fn release_devices(&mut self) {
        if let Some(pointer) = self.pointer.take() {
            pointer.release();
        }
        if let Some(keyboard) = self.keyboard.take() {
            release_v3(&keyboard, WlKeyboard::release);
        }
        if let Some(touch) = self.touch.take() {
            release_v3(&touch, WlTouch::release);
        }
        self.pointer_focus = None;
        self.keyboard_focus = None;
    }

    fn set_name(&mut self, name: String) {
        self.info.name = Some(name);
    }

    /// True only the first time it is called: the seat is new to the app.
    fn first_announcement(&mut self) -> bool {
        !std::mem::replace(&mut self.announced, true)
    }

    fn announced(&self) -> bool {
        self.announced
    }

    fn info(&self) -> &SeatInfo {
        &self.info
    }

    fn release(mut self) -> SeatInfo {
        self.release_devices();

        if self.proxy.version() >= 5 {
            self.proxy.release();
        }

        self.info
    }
}

impl Dispatch<WlSeat, SeatId> for WaylandState {
    fn event(
        state: &mut Self,
        _proxy: &WlSeat,
        event: wl_seat::Event,
        id: &SeatId,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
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
        state.push_event(if first {
            WaylandEvent::SeatAdded { id, info }
        } else {
            WaylandEvent::SeatChanged { id, info }
        });
    }
}
