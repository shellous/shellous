use std::os::fd::OwnedFd;
use std::sync::Arc;

use shellous_types::{KeyEvent, Modifiers, Size};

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

    /// A key the user bound to global shortcut `app_id:id` in the
    /// compositor's config was pressed or released (see
    /// [`Wayland::register_global_shortcut`](crate::Wayland::register_global_shortcut)).
    GlobalShortcut {
        app_id: String,
        id: String,
        pressed: bool,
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
    /// One pointer frame of scrolling: both axes at once. Amounts are
    /// logical pixels for touchpads, 15 per notch for a wheel; positive
    /// scrolls right and down.
    PointerScroll {
        seat: SeatId,
        surface: SurfaceId,
        dx: f64,
        dy: f64,
        source: ScrollSource,
        /// The fingers left the touchpad (or a wheel stopped): where
        /// kinetic scrolling takes over. May come with no amount.
        stop: bool,
        time: u32,
    },

    // Keyboard
    /// New xkb keymap for the seat. Keys are already translated with it;
    /// this is for clients that want the keymap itself.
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
    /// A key went down or up on the focused surface, translated with the
    /// seat's keymap. Repeats are not sent here: the compositor leaves them
    /// to clients (see [`WaylandEvent::KeyboardRepeat`]).
    Key {
        seat: SeatId,
        surface: SurfaceId,
        key: KeyEvent,
        time: u32,
    },
    /// Modifier state changed. The raw masks are for the keymap; `modifiers`
    /// is what they mean.
    KeyboardModifiers {
        seat: SeatId,
        depressed: u32,
        latched: u32,
        locked: u32,
        group: u32,
        modifiers: Modifiers,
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

/// An xkb v1 keymap shared by the compositor: a read-only fd of `size` bytes.
#[derive(Debug, Clone)]
pub struct Keymap {
    pub fd: Arc<OwnedFd>,
    pub size: u32,
}

/// What produced a scroll.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollSource {
    /// A mouse wheel (or tilt): turns in notches, 15 per notch.
    Wheel,
    /// Fingers on a touchpad: logical pixels of motion.
    Finger,
    /// Anything else that scrolls continuously (a trackpoint, a button
    /// held to scroll): logical pixels.
    Continuous,
}
