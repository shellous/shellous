use wayland_client::{Proxy, QueueHandle};
use wayland_client::protocol::{
    wl_keyboard::WlKeyboard,
    wl_pointer::WlPointer,
    wl_seat::{self, WlSeat},
    wl_touch::WlTouch,
};
use wayland_protocols::wp::cursor_shape::v1::client::{
    wp_cursor_shape_device_v1::{Shape, WpCursorShapeDeviceV1},
    wp_cursor_shape_manager_v1::WpCursorShapeManagerV1,
};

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

struct Pointer {
    proxy: WlPointer,
    /// Lets the compositor draw the cursor, so we need no cursor theme.
    cursor_shape: Option<WpCursorShapeDeviceV1>,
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
        (false, true) => if let Some(device) = slot.take() { release(device) },
        _ => {}
    }
}

fn release_v3<P: Proxy>(proxy: &P, release: impl FnOnce(&P)) {
    if proxy.version() >= 3 {
        release(proxy);
    }
}

impl Seat {
    pub(crate) fn new(proxy: WlSeat) -> Self {
        Self {
            proxy,
            info: SeatInfo::default(),
            pointer: None,
            keyboard: None,
            touch: None,
            announced: false,
            pointer_focus: None,
            keyboard_focus: None,
        }
    }

    pub(super) fn update_capabilities(
        &mut self,
        capabilities: wl_seat::Capability,
        cursor_shape: Option<&WpCursorShapeManagerV1>,
        queue_handle: &QueueHandle<WaylandState>,
        id: SeatId,
    ) {
        let pointer_wanted  = capabilities.contains(wl_seat::Capability::Pointer);
        let keyboard_wanted = capabilities.contains(wl_seat::Capability::Keyboard);
        let touch_wanted    = capabilities.contains(wl_seat::Capability::Touch);

        sync_device(
            &mut self.pointer,
            pointer_wanted,
            || {
                let proxy = self.proxy.get_pointer(queue_handle, id);
                let cursor_shape = cursor_shape.map(|m| m.get_pointer(&proxy, queue_handle, ()));
                Pointer { proxy, cursor_shape }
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

        if !pointer_wanted { self.pointer_focus = None; }
        if !keyboard_wanted { self.keyboard_focus = None; }

        self.info.pointer = pointer_wanted;
        self.info.keyboard = keyboard_wanted;
        self.info.touch = touch_wanted;
    }

    /// Shows the default cursor over our surface. `serial` is from `wl_pointer.enter`.
    pub(super) fn set_default_cursor(&self, serial: u32) {
        if let Some(device) = self.pointer.as_ref().and_then(|p| p.cursor_shape.as_ref()) {
            device.set_shape(serial, Shape::Default);
        }
    }

    pub(crate) fn release_devices(&mut self) {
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

    pub(super) fn set_name(&mut self, name: String) {
        self.info.name = Some(name);
    }

    /// True only the first time it is called: the seat is new to the app.
    pub(super) fn first_announcement(&mut self) -> bool {
        !std::mem::replace(&mut self.announced, true)
    }

    pub(crate) fn announced(&self) -> bool {
        self.announced
    }

    pub(crate) fn info(&self) -> &SeatInfo {
        &self.info
    }

    pub(crate) fn release(mut self) -> SeatInfo {
        self.release_devices();

        if self.proxy.version() >= 5 {
            self.proxy.release();
        }

        self.info
    }
}
