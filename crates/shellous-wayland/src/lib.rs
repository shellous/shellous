//! Wayland client for shells: layer surfaces and windows, outputs, seats and
//! input, driven from a `calloop` loop. [`Wayland`] is the entry point.

mod config;
mod dmabuf;
mod error;
mod event;
mod globals;
mod input;
mod output;
mod role;
mod seat;
mod source;
mod state;
mod surface;
mod wayland;

pub use config::{
    KeyboardInteractivity, Layer, LayerAnchor, LayerConfig, LayerConfigBuilder, Margin, SurfaceConfig, ToplevelConfig,
    ToplevelConfigBuilder,
};
pub use error::WaylandError;
pub use event::{Keymap, ScrollAxis, WaylandEvent};
pub use output::{OutputId, OutputInfo, OutputMode};
pub use seat::{SeatId, SeatInfo};
pub use shellous_types::{Rect, Rgba, Size};
pub use source::WaylandSource;
pub use surface::{Surface, SurfaceId, SurfaceState};
pub use wayland::Wayland;
