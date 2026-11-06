use wayland_client::{Proxy, QueueHandle};
use wayland_client::protocol::{
    wl_keyboard::WlKeyboard,
    wl_pointer::WlPointer,
    wl_seat::{self, WlSeat},
    wl_touch::WlTouch,
};

use crate::state::WaylandState;

pub type SeatId = u32;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SeatInfo {
    pub name: Option<String>,
    pub pointer: bool,
    pub keyboard: bool,
    pub touch: bool,
}

pub struct Seat {
    proxy: WlSeat,
    info: SeatInfo,
    pointer: Option<WlPointer>,
    keyboard: Option<WlKeyboard>,
    touch: Option<WlTouch>,
}

impl Seat {
    fn update_capabilities(
        &mut self,
        capabilities: wl_seat::Capability,
        qh: &QueueHandle<WaylandState>,
        id: SeatId,
    ) {
        let pointer  = capabilities.contains(wl_seat::Capability::Pointer);
        let keyboard = capabilities.contains(wl_seat::Capability::Keyboard);
        let touch    = capabilities.contains(wl_seat::Capability::Touch);

        if pointer && self.pointer.is_none() {
            self.pointer = Some(self.proxy.get_pointer(qh, id));
        } else if !pointer {
            if let Some(proxy) = self.pointer.take() {
                if proxy.version() >= 3 {
                    proxy.release();
                }
            }
        }

        if keyboard && self.keyboard.is_none() {
            self.keyboard = Some(self.proxy.get_keyboard(qh, id));
        } else if !keyboard {
            if let Some(proxy) = self.keyboard.take() {
                if proxy.version() >= 3 {
                    proxy.release();
                }
            }
        }

        if touch && self.touch.is_none() {
            self.touch = Some(self.proxy.get_touch(qh, id));
        } else if !touch {
            if let Some(proxy) = self.touch.take() {
                if proxy.version() >= 3 {
                    proxy.release();
                }
            }
        }

        self.info.pointer = pointer;
        self.info.keyboard = keyboard;
        self.info.touch = touch;
    }

    pub fn release_devices(&mut self) {
        if let Some(proxy) = self.pointer.take() {
            if proxy.version() >= 3 {
                proxy.release();
            }
        }

        if let Some(proxy) = self.keyboard.take() {
            if proxy.version() >= 3 {
                proxy.release();
            }
        }

        if let Some(proxy) = self.touch.take() {
            if proxy.version() >= 3 {
                proxy.release();
            }
        }
    }

    pub fn new(proxy: WlSeat) -> Self {
        Self {
            proxy,
            info: SeatInfo::default(),
            pointer: None,
            keyboard: None,
            touch: None,
        }
    }

    pub fn info(&self) -> &SeatInfo {
        &self.info
    }

    pub fn release(mut self) -> SeatInfo {
        self.release_devices();

        if self.proxy.version() >= 5 {
            self.proxy.release();
        }

        self.info
    }
}
