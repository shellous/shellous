//! Wayland client for shells: layer surfaces and windows, outputs, seats and
//! input, driven from a `calloop` loop. [`Wayland`] is the entry point.

mod config;
mod dmabuf;
mod error;
mod event;
mod globals;
mod input;
mod keyboard;
mod output;
mod role;
mod seat;
#[cfg(feature = "hyprland")]
mod shortcuts;
mod source;
mod state;
mod surface;
mod wayland;

pub use config::{
    IntoSurfaceConfig, KeyboardInteractivity, Layer, LayerAnchor, LayerConfig, LayerConfigBuilder,
    Margin, SurfaceConfig, ToplevelConfig, ToplevelConfigBuilder,
};
pub use error::WaylandError;
pub use event::{Keymap, ScrollSource, WaylandEvent};
pub use output::{OutputId, OutputInfo, OutputMode};
pub use seat::{SeatId, SeatInfo};
pub use shellous_types::{KeyEvent, KeyState, Keysym, Modifiers, Rect, Rgba, Size};
pub use source::WaylandSource;
pub use surface::{Surface, SurfaceId, SurfaceState};
pub use wayland::Wayland;
