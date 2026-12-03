use std::os::fd::OwnedFd;
use std::sync::Arc;

use shellous_types::Size;

use crate::output::{OutputId, OutputInfo};
use crate::seat::{SeatId, SeatInfo};
use crate::surface::SurfaceId;

#[derive(Debug, Clone)]
pub enum WaylandEvent {
    // Inputs
    SeatAdded {
        id: SeatId,
        info: SeatInfo,
    },
    SeatChanged {
        id: SeatId,
        info: SeatInfo,
    },
    SeatRemoved {
        id: SeatId,
    },

    // Outputs
    OutputAdded {
        id: OutputId,
        info: OutputInfo,
    },
    OutputChanged {
        id: OutputId,
        info: OutputInfo,
    },
    OutputRemoved {
        id: OutputId,
    },

    // Surfaces
    /// The compositor set the surface size (logical pixels). Draw and commit a
    /// buffer of `size * scale` to map or update the surface.
    SurfaceConfigured {
        id: SurfaceId,
        size: Size,
    },
    /// Preferred buffer scale changed. Re-render at `size * scale`.
    SurfaceScaleChanged {
        id: SurfaceId,
        scale: f64,
    },
    SurfaceCloseRequested {
        id: SurfaceId,
    },
    /// A good time to draw the next frame. `time` is in milliseconds with an
    /// undefined base: use it for animation deltas only.
    SurfaceFrameReady {
        id: SurfaceId,
        time: u32,
    },

    // Pointer
    PointerEnter {
        seat: SeatId,
        surface: SurfaceId,
        x: f64,
        y: f64,
    },
    PointerLeave {
        seat: SeatId,
        surface: SurfaceId,
    },
    PointerMotion {
        seat: SeatId,
        surface: SurfaceId,
        x: f64,
        y: f64,
        time: u32,
    },
    /// `button` is a Linux input event code (`BTN_LEFT` = 0x110).
    PointerButton {
        seat: SeatId,
        surface: SurfaceId,
        button: u32,
        pressed: bool,
        time: u32,
    },
    PointerScroll {
        seat: SeatId,
        surface: SurfaceId,
        axis: ScrollAxis,
        value: f64,
        time: u32,
    },

    // Keyboard
    /// New xkb keymap for the seat. Map it with xkbcommon.
    KeyboardKeymap {
        seat: SeatId,
        keymap: Keymap,
    },
    KeyboardEnter {
        seat: SeatId,
        surface: SurfaceId,
    },
    KeyboardLeave {
        seat: SeatId,
        surface: SurfaceId,
    },
    /// `key` is a Linux evdev scancode. Add 8 for the xkb keycode.
    Key {
        seat: SeatId,
        surface: SurfaceId,
        key: u32,
        pressed: bool,
        time: u32,
    },
    KeyboardModifiers {
        seat: SeatId,
        depressed: u32,
        latched: u32,
        locked: u32,
        group: u32,
    },
    /// Key repeat settings. `rate` 0 disables repeat.
    KeyboardRepeat {
        seat: SeatId,
        rate: i32,
        delay: i32,
    },
}

impl WaylandEvent {
    /// Events that can fire many times per second (input, frames).
    /// Logged at `trace` instead of `debug`.
    pub(crate) fn is_frequent(&self) -> bool {
        matches!(
            self,
            Self::SurfaceFrameReady { .. }
                | Self::PointerMotion { .. }
                | Self::PointerButton { .. }
                | Self::PointerScroll { .. }
                | Self::PointerEnter { .. }
                | Self::PointerLeave { .. }
                | Self::Key { .. }
                | Self::KeyboardModifiers { .. }
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollAxis {
    Vertical,
    Horizontal,
}

/// An xkb v1 keymap shared by the compositor: a read-only fd of `size` bytes.
#[derive(Debug, Clone)]
pub struct Keymap {
    pub fd: Arc<OwnedFd>,
    pub size: u32,
}
